use async_trait::async_trait;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use futures_util::stream;
use sovereign_llm::{
    can_hold_dual_models, encode_image_as_data_url, log_model_swap, parse_nvidia_smi_csv,
    route_task, select_model_for_task, CompletionOptions, CompletionResponse, GpuCoordinator,
    JobPriority, LlamaServerSupervisor, LlmBackend, LlmRuntimeConfig, ModelEntry, ModelRegistry,
    OpenAiCompatClient, OpenAiSseAssembler, ResidentModelInfo, ShaCacheStore,
    SovereignVisionClient, StreamChunk, VramProbe, VramSnapshot, MIN_VLM_OUTPUT_TOKENS,
};
use sovereign_types::{
    ChatMessage, ChatRole, ModelRole, Result, SovereignError, TaskKind, VisionClient,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_llm_test_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample_registry(base: &Path) -> ModelRegistry {
    ModelRegistry {
        code: Some(ModelEntry {
            id: "qwen2.5-coder-7b".into(),
            role: ModelRole::Code,
            model_path: base.join("coder.gguf"),
            size_bytes: None,
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        reasoning: None,
        vision: Some(ModelEntry {
            id: "qwen2.5-vl-7b".into(),
            role: ModelRole::Vision,
            model_path: base.join("vl.gguf"),
            size_bytes: None,
            sha256: None,
            mmproj_path: Some(base.join("mmproj.gguf")),
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        extra: Vec::new(),
    }
}

#[derive(Default)]
struct MockBackendState {
    events: Vec<String>,
    resident: Option<ResidentModelInfo>,
    delay_ms: u64,
    last_images: Vec<String>,
    last_max_tokens: Option<u32>,
}

struct MockBackend {
    state: Arc<Mutex<MockBackendState>>,
}

impl MockBackend {
    fn new(delay_ms: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(MockBackendState {
                delay_ms,
                ..MockBackendState::default()
            })),
        }
    }
}

#[async_trait]
impl LlmBackend for MockBackend {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
        let mut guard = self.state.lock().unwrap();
        let prev_id = guard.resident.as_ref().map(|prev| prev.model_id.clone());
        match prev_id {
            Some(prev_id) if prev_id != model.id => {
                guard.events.push(format!("stop:{prev_id}"));
                guard.events.push(format!("start:{}", model.id));
            }
            None => {
                guard.events.push(format!("start:{}", model.id));
            }
            Some(_) => {}
        }
        guard.resident = Some(ResidentModelInfo {
            model_id: model.id.clone(),
            role: model.role,
        });
        Ok(())
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        self.ensure_loaded(model).await?;
        let delay = {
            let mut guard = self.state.lock().unwrap();
            let tag = messages
                .last()
                .map(|m| m.content.clone())
                .unwrap_or_default();
            guard.events.push(format!("run:{}:{tag}", model.id));
            guard.last_images = messages.iter().flat_map(|m| m.images.clone()).collect();
            guard.last_max_tokens = opts.max_tokens;
            guard.delay_ms
        };
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        Ok(CompletionResponse {
            content: format!("ok:{}", model.id),
            tool_calls: Vec::new(),
            model: model.id.clone(),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let resp = self.complete(model, messages, opts).await?;
        if let Some(sender) = tx {
            let _ = sender.send(StreamChunk::Token(resp.content.clone()));
            let _ = sender.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> Result<()> {
        let mut guard = self.state.lock().unwrap();
        if let Some(prev) = guard.resident.take() {
            guard.events.push(format!("unload:{}", prev.model_id));
        }
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        self.state.lock().unwrap().resident.clone()
    }
}

#[test]
fn rule_router_table_and_fallback() {
    let reg = sample_registry(Path::new("."));

    // Image attachment overrides prompt/bot to Vision
    assert_eq!(
        route_task(
            "summarise pump",
            &["scan.png".into()],
            Some(ModelRole::Reasoning)
        ),
        TaskKind::Vision
    );
    // Visual bot role -> Vision
    assert_eq!(
        route_task("check log", &[], Some(ModelRole::Vision)),
        TaskKind::Vision
    );
    // Code keywords or Code bot -> Code
    assert_eq!(
        route_task("write a python script for RMS", &[], None),
        TaskKind::Code
    );
    assert_eq!(
        route_task("inspect trend", &[], Some(ModelRole::Code)),
        TaskKind::Code
    );
    // General reasoning falls back to Code when models.reasoning is absent
    let kind = route_task(
        "Summarise P-12 vibration vs SOP",
        &[],
        Some(ModelRole::Reasoning),
    );
    assert_eq!(kind, TaskKind::Reasoning);
    assert_eq!(
        select_model_for_task(kind, &reg).unwrap().id,
        "qwen2.5-coder-7b"
    );
}

#[test]
fn sha_cache_verifies_once_and_rejects_tamper() {
    let tmp = TempDirGuard::new("sha cache with spaces");
    let asset = tmp.path().join("model file.gguf");
    fs::write(&asset, b"maos-sovereign-mock-gguf-payload").unwrap();

    let cache = ShaCacheStore::in_data_dir(&tmp.path().join("data dir"));
    let h1 = cache.verify_file(&asset, Some(32), None).unwrap();
    let h2 = cache.verify_file(&asset, Some(32), Some(&h1)).unwrap();
    assert_eq!(h1, h2);
    assert!(tmp
        .path()
        .join("data dir")
        .join("sha256_cache.json")
        .is_file());

    // Wrong expected sha fails closed
    let err = cache
        .verify_file(&asset, Some(32), Some(&"0".repeat(64)))
        .unwrap_err();
    assert!(matches!(err, SovereignError::PolicyDenied(_)));
}

#[test]
fn llama_args_support_paths_with_spaces_and_vlm_flags() {
    let tmp = TempDirGuard::new("args space");
    let cfg = LlmRuntimeConfig {
        data_dir: tmp.path().join("data dir"),
        llama_server_bin: Some(tmp.path().join("llama dir").join("llama-server.exe")),
        llama_server_sha256: None,
        context_size: 8192,
        code_context_window: 16384,
        parallel_slots: 1,
        gpu_layers: 99,
        vlm_image_min_tokens: 1024,
        cache_prompt: true,
        draft_model_path: None,
        startup_timeout_ms: 5000,
        registry: sample_registry(&tmp.path().join("models dir")),
    };
    let sup = LlamaServerSupervisor::new(cfg.clone());
    let vl = cfg.registry.vision.as_ref().unwrap();
    let args = sup.build_llama_args(vl, 18080);

    assert!(args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
    assert!(args.windows(2).any(|w| w == ["--port", "18080"]));
    assert!(args.iter().any(|a| a == "--jinja"));
    assert!(args.windows(2).any(|w| w == ["--parallel", "1"]));
    assert!(args.windows(2).any(|w| w == ["-ngl", "99"]));
    assert!(args.windows(2).any(|w| w == ["-c", "4096"]));
    assert!(args.windows(2).any(|w| w == ["-fa", "on"]));
    assert!(args.windows(2).any(|w| w == ["-ctk", "q8_0"]));
    assert!(args.windows(2).any(|w| w == ["-ctv", "q8_0"]));
    assert!(args.windows(2).any(|w| w == ["--image-min-tokens", "1024"]));
    assert!(args.iter().any(|a| a.contains("models dir")));

    let code_entry = cfg.registry.code.as_ref().unwrap();
    let code_args = sup.build_llama_args(code_entry, 18081);
    assert!(code_args.windows(2).any(|w| w == ["-c", "16384"]));
}

#[test]
fn code_context_window_defaults_and_clamps_without_altering_global_context_size() {
    let tmp = TempDirGuard::new("code_ctx");
    let base = tmp.path();

    let omitted = LlmRuntimeConfig::from_toml_str("[runtime]\n", base, None).unwrap();
    assert_eq!(omitted.context_size, 8192);
    assert_eq!(omitted.code_context_window, 16384);

    let low = LlmRuntimeConfig::from_toml_str("[code]\ncontext_window = 1024\n", base, None).unwrap();
    assert_eq!(low.context_size, 8192);
    assert_eq!(low.code_context_window, 4096);

    let high = LlmRuntimeConfig::from_toml_str("[code]\ncontext_window = 65536\n", base, None).unwrap();
    assert_eq!(high.context_size, 8192);
    assert_eq!(high.code_context_window, 32768);

    let custom = LlmRuntimeConfig::from_toml_str("[code]\ncontext_window = 12288\n", base, None).unwrap();
    assert_eq!(custom.context_size, 8192);
    assert_eq!(custom.code_context_window, 12288);
}

#[test]
fn nvidia_smi_csv_parser_handles_valid_and_invalid_outputs() {
    let parsed = parse_nvidia_smi_csv("1156, 8188\r\n").unwrap();
    assert_eq!(parsed.used_mb, 1156);
    assert_eq!(parsed.total_mb, 8188);
    assert_eq!(parse_nvidia_smi_csv(""), None);
    assert_eq!(parse_nvidia_smi_csv("error, 0"), None);
}

#[tokio::test]
async fn gpu_queue_orders_by_priority_and_swaps_cleanly() {
    let reg = sample_registry(Path::new("."));
    let backend = Arc::new(MockBackend::new(40));
    let state = Arc::clone(&backend.state);
    let coord = GpuCoordinator::new(reg, backend);

    let msg = |text: &str| {
        vec![ChatMessage {
            role: ChatRole::User,
            content: text.to_owned(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }]
    };

    let c1 = Arc::clone(&coord);
    let h_hold = tokio::spawn(async move {
        c1.complete(
            ModelRole::Code,
            JobPriority::Background,
            msg("hold"),
            CompletionOptions::default(),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(10)).await;

    let c2 = Arc::clone(&coord);
    let h_bg = tokio::spawn(async move {
        c2.complete(
            ModelRole::Code,
            JobPriority::Background,
            msg("bg"),
            CompletionOptions::default(),
        )
        .await
    });
    let c3 = Arc::clone(&coord);
    let h_ing = tokio::spawn(async move {
        c3.complete(
            ModelRole::Vision,
            JobPriority::Ingest,
            msg("ingest"),
            CompletionOptions::default(),
        )
        .await
    });
    let c4 = Arc::clone(&coord);
    let h_int = tokio::spawn(async move {
        c4.complete(
            ModelRole::Code,
            JobPriority::Interactive,
            msg("interactive"),
            CompletionOptions::default(),
        )
        .await
    });

    assert!(coord.status().queue_depth >= 1);

    assert_eq!(
        h_hold.await.unwrap().unwrap().content,
        "ok:qwen2.5-coder-7b"
    );
    assert_eq!(h_int.await.unwrap().unwrap().content, "ok:qwen2.5-coder-7b");
    assert_eq!(h_ing.await.unwrap().unwrap().content, "ok:qwen2.5-vl-7b");
    assert_eq!(h_bg.await.unwrap().unwrap().content, "ok:qwen2.5-coder-7b");

    let events = state.lock().unwrap().events.clone();
    let run_order: Vec<&str> = events
        .iter()
        .filter(|e| e.starts_with("run:"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        run_order,
        vec![
            "run:qwen2.5-coder-7b:hold",
            "run:qwen2.5-coder-7b:interactive",
            "run:qwen2.5-vl-7b:ingest",
            "run:qwen2.5-coder-7b:bg",
        ]
    );
    assert!(events.iter().any(|e| e == "stop:qwen2.5-coder-7b"));
    assert!(events.iter().any(|e| e == "stop:qwen2.5-vl-7b"));

    coord.shutdown().await;
    assert_eq!(coord.status().queue_depth, 0);
    assert_eq!(coord.status().model_resident, None);
}

#[tokio::test]
async fn openai_sse_reassembles_fragmented_tool_calls_over_http() {
    let mut asm = OpenAiSseAssembler::default();
    assert_eq!(
        asm.push_payload(
            r#"{"model":"qwen2.5-coder-7b","choices":[{"delta":{"content":"Check "}}]}"#
        )
        .unwrap(),
        Some("Check ".to_owned())
    );
    assert_eq!(
        asm.push_payload(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"kb_search","arguments":"{\"query\":\"P-"}}]}}]}"#
        )
        .unwrap(),
        None
    );
    assert_eq!(
        asm.push_payload(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"12\"}"}}]},"finish_reason":"tool_calls"}]}"#
        )
        .unwrap(),
        None
    );
    let done = asm.finish("fallback").unwrap();
    assert_eq!(done.content, "Check ");
    assert_eq!(done.tool_calls.len(), 1);
    assert_eq!(done.tool_calls[0].name, "kb_search");
    assert_eq!(done.tool_calls[0].arguments["query"], "P-12");

    // Live HTTP SSE stream test over Axum
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks = vec![
                Ok::<_, std::convert::Infallible>(
                    "data: {\"model\":\"mock-coder\",\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n".to_owned(),
                ),
                Ok("data: {\"choices\":[{\"delta\":{\"content\":\"P-12\"}}]}\n\n".to_owned()),
                Ok("data: [DONE]\n\n".to_owned()),
            ];
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream::iter(chunks)))
                .unwrap()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = OpenAiCompatClient::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let resp = client
        .stream_complete(
            &format!("http://{addr}"),
            "mock-coder",
            &[ChatMessage {
                role: ChatRole::User,
                content: "ping".into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            &CompletionOptions::default(),
            Some(tx),
        )
        .await
        .unwrap();
    server.abort();

    assert_eq!(resp.content, "Hi P-12");
    assert_eq!(rx.recv().await.unwrap(), StreamChunk::Token("Hi ".into()));
    assert_eq!(rx.recv().await.unwrap(), StreamChunk::Token("P-12".into()));
}

#[tokio::test]
async fn openai_client_extracts_embedded_qwen_double_brace_and_tag_tool_calls() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks = vec![
                Ok::<_, std::convert::Infallible>(
                    "data: {\"model\":\"qwen2.5-coder-7b\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null},\"tool_calls\":null}]}\n\n".to_owned(),
                ),
                Ok(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"{{\\\"name\\\": \\\"kb_search\\\", \\\"arguments\\\": {\\\"query\\\": \\\"P-12 vibration\\\"}}}\"}}]}\n\n".to_owned(),
                ),
                Ok(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"\\n<tool_call>{\\\"name\\\": \\\"make_xlsx\\\", \\\"arguments\\\": {\\\"sheet_name\\\": \\\"P12\\\"}}</tool_call>\"}}]}\n\n".to_owned(),
                ),
                Ok("data: [DONE]\n\n".to_owned()),
            ];
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream::iter(chunks)))
                .unwrap()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let opts = CompletionOptions {
        tools: vec![
            sovereign_llm::ToolDefinition::function(
                "kb_search",
                "search",
                serde_json::json!({"type": "object"}),
            ),
            sovereign_llm::ToolDefinition::function(
                "make_xlsx",
                "xlsx",
                serde_json::json!({"type": "object"}),
            ),
        ],
        ..CompletionOptions::default()
    };

    let client = OpenAiCompatClient::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    let resp = client
        .stream_complete(
            &format!("http://{addr}"),
            "qwen2.5-coder-7b",
            &[ChatMessage {
                role: ChatRole::User,
                content: "Check P-12 and make xlsx".into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            &opts,
            Some(tx),
        )
        .await
        .unwrap();
    server.abort();

    assert_eq!(resp.tool_calls.len(), 2);
    assert_eq!(resp.tool_calls[0].name, "kb_search");
    assert_eq!(resp.tool_calls[0].arguments["query"], "P-12 vibration");
    assert_eq!(resp.tool_calls[1].name, "make_xlsx");
    assert_eq!(resp.tool_calls[1].arguments["sheet_name"], "P12");
    assert!(resp.content.is_empty());
}

#[tokio::test]
async fn vision_client_validates_bounds_and_enforces_min_tokens() {
    let tmp = TempDirGuard::new("vision");
    let bad = tmp.path().join("notes.txt");
    fs::write(&bad, b"not an image").unwrap();
    assert!(matches!(
        encode_image_as_data_url(&bad),
        Err(SovereignError::InvalidInput(_))
    ));

    let png = tmp.path().join("scan.png");
    fs::write(&png, b"\x89PNG\r\n\x1a\nfake").unwrap();

    let reg = sample_registry(tmp.path());
    let backend = Arc::new(MockBackend::new(0));
    let state = Arc::clone(&backend.state);
    let coord = GpuCoordinator::new(reg, backend);
    let vision = SovereignVisionClient::new(Arc::clone(&coord));

    let out = vision.describe_image(&png, "Extract tags").await.unwrap();
    assert_eq!(out, "ok:qwen2.5-vl-7b");

    {
        let recorded = state.lock().unwrap();
        assert!(recorded.last_max_tokens.unwrap() >= MIN_VLM_OUTPUT_TOKENS);
        assert!(recorded.last_images[0].starts_with("data:image/png;base64,"));
    }
    coord.shutdown().await;
}

struct GpuLockGuard(PathBuf);

impl GpuLockGuard {
    fn acquire() -> Self {
        let lock_path = PathBuf::from(r"C:\maos-sovereign-wt\gpu.lock");
        if lock_path.exists() {
            panic!("GPU lock already active at {}", lock_path.display());
        }
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&lock_path)
            .expect("failed creating gpu.lock");
        let _ = writeln!(f, "pid={} test=sovereign_llm_gpu_swap", std::process::id());
        Self(lock_path)
    }
}

impl Drop for GpuLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[tokio::test]
#[ignore = "requires local RTX 4060 GPU, Stage 0 llama-server.exe, and GGUF models"]
async fn stage0_real_llama_server_coder_vlm_swap_and_vision() {
    let _gpu_lock = GpuLockGuard::acquire();
    let tmp = TempDirGuard::new("real_gpu");

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let cfg_path = std::env::var("SOVEREIGN_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root.join("sovereign.example.toml"));

    let cfg = LlmRuntimeConfig::from_toml_file(&cfg_path, Some(tmp.path())).unwrap();
    let sup = Arc::new(LlamaServerSupervisor::new(cfg.clone()));
    let coord = GpuCoordinator::new(cfg.registry.clone(), sup.clone());

    // 1. Start Coder-7B and run a completion
    let coder_resp = coord
        .complete(
            ModelRole::Code,
            JobPriority::Interactive,
            vec![ChatMessage {
                role: ChatRole::User,
                content: "Reply with the single token: P12_OK".into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            CompletionOptions {
                max_tokens: Some(32),
                temperature: Some(0.0),
                ..CompletionOptions::default()
            },
        )
        .await
        .expect("coder completion should succeed");
    assert!(!coder_resp.content.trim().is_empty());
    assert_eq!(
        coord.status().model_resident.as_deref(),
        Some("qwen2.5-coder-7b")
    );

    // 2. Swap to Qwen2.5-VL-7B and inspect fixture image via VisionClient
    let fixture_png = repo_root
        .join("crates")
        .join("sovereign-ingest")
        .join("tests")
        .join("fixtures")
        .join("pump_p12_inspection_scan.png");
    let vision = SovereignVisionClient::new(Arc::clone(&coord));
    let vlm_out = vision
        .describe_image(
            &fixture_png,
            "Read equipment tag and vibration value. Reply strictly as JSON {\"tags\":[],\"values\":[],\"notes\":[]}.",
        )
        .await
        .expect("VLM inspection should succeed");
    assert!(!vlm_out.trim().is_empty());
    assert_eq!(
        coord.status().model_resident.as_deref(),
        Some("qwen2.5-vl-7b")
    );

    // 3. Clean unload
    coord.shutdown().await;
    assert_eq!(coord.status().model_resident, None);
}

#[tokio::test]
async fn vram_cache_honors_ttl_before_refreshing() {
    use sovereign_llm::{VramCache, VramSnapshot};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let cache = VramCache::new(Duration::from_millis(80));

    let fetch = || {
        let c = Arc::clone(&calls);
        async move {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            Some(VramSnapshot {
                used_mb: 1000 + n as u64,
                total_mb: 8188,
            })
        }
    };

    let s1 = cache.get_with(fetch).await.unwrap();
    let s2 = cache.get_with(fetch).await.unwrap();
    assert_eq!(s1, s2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    tokio::time::sleep(Duration::from_millis(100)).await;
    let s3 = cache.get_with(fetch).await.unwrap();
    assert_eq!(s3.used_mb, 1002);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn captured_tool_call_fixtures_prefer_native_and_parse_fallback_variants() {
    use sovereign_llm::client::extract_fallback_tool_calls;

    let allowed = vec![
        sovereign_llm::ToolDefinition::function(
            "kb_search",
            "search",
            serde_json::json!({"type": "object"}),
        ),
        sovereign_llm::ToolDefinition::function(
            "make_xlsx",
            "xlsx",
            serde_json::json!({"type": "object"}),
        ),
    ];

    // 1. Native `--jinja` SSE tool_calls stream takes precedence even when content also has JSON.
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks = vec![
                Ok::<_, std::convert::Infallible>(
                    "data: {\"model\":\"qwen2.5-coder-7b\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Checking KB: {\\\"name\\\":\\\"make_xlsx\\\",\\\"arguments\\\":{}}\",\"tool_calls\":[{\"index\":0,\"id\":\"call_native_1\",\"type\":\"function\",\"function\":{\"name\":\"kb_search\",\"arguments\":\"{\\\"query\\\":\"}}]}}]}\n\n".to_owned(),
                ),
                Ok(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"P-12\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n".to_owned(),
                ),
                Ok("data: [DONE]\n\n".to_owned()),
            ];
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream::iter(chunks)))
                .unwrap()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let opts = CompletionOptions {
        tools: allowed.clone(),
        ..CompletionOptions::default()
    };
    let client = OpenAiCompatClient::new();
    let resp = client
        .stream_complete(
            &format!("http://{addr}"),
            "qwen2.5-coder-7b",
            &[ChatMessage::new(ChatRole::User, "Check P-12")],
            &opts,
            None,
        )
        .await
        .unwrap();
    server.abort();

    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].id, "call_native_1");
    assert_eq!(resp.tool_calls[0].name, "kb_search");
    assert_eq!(resp.tool_calls[0].arguments["query"], "P-12");

    // 2. Multi-turn request serialization carries structured assistant tool_calls + tool reply.
    let history = vec![
        ChatMessage::new(ChatRole::User, "Check P-12"),
        ChatMessage {
            role: ChatRole::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: resp.tool_calls.clone(),
            images: Vec::new(),
        },
        ChatMessage {
            role: ChatRole::Tool,
            content: r#"{"ok":true,"count":1}"#.into(),
            tool_call_id: Some("call_native_1".into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
    ];
    let body = OpenAiCompatClient::build_request_body("qwen2.5-coder-7b", &history, &opts, true);
    assert_eq!(body["messages"][1]["tool_calls"][0]["id"], "call_native_1");
    assert_eq!(
        body["messages"][1]["tool_calls"][0]["function"]["name"],
        "kb_search"
    );
    assert_eq!(body["messages"][2]["tool_call_id"], "call_native_1");

    // 3. Real captured fallback formats: fenced JSON + `parameters` key + array wrapper,
    // while ignoring non-tool JSON objects in prose.
    let mut fenced_resp = CompletionResponse {
        content: concat!(
            "```json\n",
            r#"[{"name": "kb_search", "parameters": {"query": "P-12 vibration"}}, {"name": "unrelated_schema", "arguments": {"x": 1}}]"#,
            "\n```"
        )
        .to_owned(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    };
    extract_fallback_tool_calls(&mut fenced_resp, &allowed).unwrap();
    assert_eq!(fenced_resp.tool_calls.len(), 1);
    assert_eq!(fenced_resp.tool_calls[0].name, "kb_search");
    assert_eq!(
        fenced_resp.tool_calls[0].arguments["query"],
        "P-12 vibration"
    );

    let mut array_only = CompletionResponse {
        content: r#"[{"name": "kb_search", "arguments": {"query": "T-07"}}, {"name": "make_xlsx", "arguments": {"sheet_name": "S1"}}]"#.to_owned(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    };
    extract_fallback_tool_calls(&mut array_only, &allowed).unwrap();
    assert_eq!(array_only.tool_calls.len(), 2);
    assert!(array_only.content.is_empty());

    // 4. Bare deliverable JSON argument object requires ```json fence; un-fenced prose JSON is ignored.
    let mut bare_prose = CompletionResponse {
        content: concat!(
            "Example schema shape: ",
            r#"{"title": "Sample", "sections": [{"heading": "Summary", "paragraphs": ["ok"]}]}"#
        )
        .to_owned(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    };
    let mut with_docx = allowed.clone();
    with_docx.push(sovereign_llm::ToolDefinition::function(
        "make_docx",
        "docx",
        serde_json::json!({"type": "object"}),
    ));
    extract_fallback_tool_calls(&mut bare_prose, &with_docx).unwrap();
    assert!(
        bare_prose.tool_calls.is_empty(),
        "un-fenced JSON in final prose must not trigger Pass 2 tool extraction"
    );

    let mut bare_docx = CompletionResponse {
        content: concat!(
            "Here is the memo via `make_docx`:\n```json\n",
            r#"{"filename": "p12_memo", "sections": [{"heading": "Summary", "paragraphs": ["4.5 mm/s"]}]}"#,
            "\n```"
        )
        .to_owned(),
        tool_calls: Vec::new(),
        model: "qwen2.5-coder-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    };
    // Not extracted unless `make_docx` is in allowed tools.
    extract_fallback_tool_calls(&mut bare_docx, &allowed).unwrap();
    assert!(bare_docx.tool_calls.is_empty());

    extract_fallback_tool_calls(&mut bare_docx, &with_docx).unwrap();
    assert_eq!(bare_docx.tool_calls.len(), 1);
    assert_eq!(bare_docx.tool_calls[0].name, "make_docx");
    assert_eq!(bare_docx.tool_calls[0].arguments["title"], "p12_memo");
}

#[tokio::test]
async fn reasoning_model_routes_docs_summaries_and_unattached_kb_with_at_most_one_swap() {
    let mut reg = sample_registry(Path::new("."));
    reg.reasoning = Some(ModelEntry {
        id: "qwen2.5-7b-instruct".into(),
        role: ModelRole::Reasoning,
        model_path: Path::new("qwen2.5-7b-instruct.gguf").to_path_buf(),
        size_bytes: None,
        sha256: None,
        mmproj_path: None,
        mmproj_size_bytes: None,
        mmproj_sha256: None,
        supports_thinking: false,
    });

    // Summary/deliverable prompts stay on Reasoning even if they mention "formula" or "script",
    // and unattached Vision-bot kb_search lookups avoid a pointless VLM swap.
    let docx_heavy =
        "Summarize Pump P-12 vibration thresholds, include the RMS calculation formula, and produce a Word memo using make_docx.";
    assert_eq!(
        route_task(docx_heavy, &[], Some(ModelRole::Reasoning)),
        TaskKind::Reasoning
    );
    assert_eq!(
        select_model_for_task(TaskKind::Reasoning, &reg).unwrap().id,
        "qwen2.5-7b-instruct"
    );
    assert_eq!(
        route_task(
            "Use kb_search for 'pump_p12_inspection_scan' and note whether requires_review is true.",
            &[],
            Some(ModelRole::Vision),
        ),
        TaskKind::Reasoning
    );
    assert_eq!(
        route_task(
            "Summarize P-12 logs.",
            &["scan.png".into()],
            Some(ModelRole::Reasoning),
        ),
        TaskKind::Vision
    );

    let backend = Arc::new(MockBackend::new(0));
    let state = Arc::clone(&backend.state);
    let coord = GpuCoordinator::new(reg, backend);
    let msg = |text: &str| {
        vec![ChatMessage {
            role: ChatRole::User,
            content: text.to_owned(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }]
    };

    // Start with Code model resident, then execute a 3-turn docx-heavy workflow.
    coord
        .complete(
            ModelRole::Code,
            JobPriority::Interactive,
            msg("python helper"),
            CompletionOptions::default(),
        )
        .await
        .unwrap();
    let role = ModelRole::from(route_task(docx_heavy, &[], Some(ModelRole::Reasoning)));
    for turn in ["step1:kb_search", "step2:make_docx", "step3:summary"] {
        let out = coord
            .complete(
                role,
                JobPriority::Interactive,
                msg(turn),
                CompletionOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(out.model, "qwen2.5-7b-instruct");
    }

    let events = state.lock().unwrap().events.clone();
    let starts_after_code: Vec<&str> = events
        .iter()
        .skip_while(|e| *e != "run:qwen2.5-coder-7b:python helper")
        .skip(1)
        .filter(|e| e.starts_with("start:"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        starts_after_code,
        vec!["start:qwen2.5-7b-instruct"],
        "docx-heavy workflow must perform at most 1 swap into Reasoning model: {events:?}"
    );
    coord.shutdown().await;
}

#[test]
fn request_body_has_cache_prompt_when_enabled() {
    let msgs = vec![ChatMessage::new(ChatRole::User, "Hello")];
    let opts = CompletionOptions::default();

    let enabled_body = OpenAiCompatClient::build_request_body_with_cache(
        "qwen2.5-7b-instruct",
        &msgs,
        &opts,
        false,
        true,
    );
    assert_eq!(enabled_body["cache_prompt"], serde_json::json!(true));

    let disabled_body = OpenAiCompatClient::build_request_body_with_cache(
        "qwen2.5-7b-instruct",
        &msgs,
        &opts,
        false,
        false,
    );
    assert!(disabled_body.get("cache_prompt").is_none());

    // Default helper & TOML config default cache_prompt to true and allow explicit false.
    let default_body =
        OpenAiCompatClient::build_request_body("qwen2.5-7b-instruct", &msgs, &opts, false);
    assert_eq!(default_body["cache_prompt"], serde_json::json!(true));

    let tmp = TempDirGuard::new("cache_prompt_cfg");
    let cfg_default = LlmRuntimeConfig::from_toml_str("", tmp.path(), None).unwrap();
    assert!(cfg_default.cache_prompt);
    let cfg_disabled =
        LlmRuntimeConfig::from_toml_str("[runtime]\ncache_prompt = false\n", tmp.path(), None)
            .unwrap();
    assert!(!cfg_disabled.cache_prompt);
}

#[test]
fn llama_args_include_draft_model_only_when_set() {
    let tmp = TempDirGuard::new("draft_model");
    let base_toml = r#"
[models.reasoning]
id = "qwen2.5-7b-instruct"
model_path = "./main.gguf"
"#;
    let cfg_none = LlmRuntimeConfig::from_toml_str(base_toml, tmp.path(), None).unwrap();
    assert!(cfg_none.draft_model_path.is_none());
    let sup_none = LlamaServerSupervisor::new(cfg_none.clone());
    let args_none = sup_none.build_llama_args(cfg_none.registry.reasoning.as_ref().unwrap(), 18080);
    assert!(!args_none.iter().any(|a| a == "--spec-draft-model"));

    let with_draft = format!("[runtime]\ndraft_model_path = \"./draft.gguf\"\n{base_toml}");
    let cfg_set = LlmRuntimeConfig::from_toml_str(&with_draft, tmp.path(), None).unwrap();
    let expected_draft = cfg_set
        .draft_model_path
        .as_ref()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let sup_set = LlamaServerSupervisor::new(cfg_set.clone());
    let args_set = sup_set.build_llama_args(cfg_set.registry.reasoning.as_ref().unwrap(), 18080);
    assert!(args_set
        .windows(2)
        .any(|w| w == ["--spec-draft-model", expected_draft.as_str()]));
}

#[tokio::test]
async fn cancelled_swap_syncs_resident_info_and_rapid_shutdown_completes() {
    struct CancelMockBackend {
        resident: Arc<Mutex<Option<ResidentModelInfo>>>,
    }
    #[async_trait]
    impl LlmBackend for CancelMockBackend {
        async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
            *self.resident.lock().unwrap() = Some(ResidentModelInfo {
                model_id: model.id.clone(),
                role: model.role,
            });
            Ok(())
        }
        async fn complete(
            &self,
            model: &ModelEntry,
            _messages: &[ChatMessage],
            _opts: &CompletionOptions,
        ) -> Result<CompletionResponse> {
            if model.role == ModelRole::Vision {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.ensure_loaded(model).await?;
            Ok(CompletionResponse {
                content: "ok".into(),
                tool_calls: Vec::new(),
                model: model.id.clone(),
                finish_reason: Some("stop".into()),
                usage: None,
            })
        }
        async fn stream_complete(
            &self,
            model: &ModelEntry,
            messages: &[ChatMessage],
            opts: &CompletionOptions,
            _tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> Result<CompletionResponse> {
            self.complete(model, messages, opts).await
        }
        async fn unload(&self) -> Result<()> {
            *self.resident.lock().unwrap() = None;
            Ok(())
        }
        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            self.resident.lock().unwrap().clone()
        }
    }

    let tmp = TempDirGuard::new("cancel_sync");
    let backend = Arc::new(CancelMockBackend {
        resident: Arc::new(Mutex::new(None)),
    });
    let coord = GpuCoordinator::new(sample_registry(tmp.path()), backend);
    coord
        .complete(
            ModelRole::Code,
            JobPriority::Interactive,
            vec![ChatMessage::new(ChatRole::User, "hi")],
            CompletionOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        coord.status().model_resident.as_deref(),
        Some("qwen2.5-coder-7b")
    );

    let timed = tokio::time::timeout(
        Duration::from_millis(30),
        coord.complete(
            ModelRole::Vision,
            JobPriority::Interactive,
            vec![ChatMessage::new(ChatRole::User, "swap")],
            CompletionOptions::default(),
        ),
    )
    .await;
    assert!(timed.is_err());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let snap = coord.status();
    assert_eq!(snap.model_resident.as_deref(), Some("qwen2.5-coder-7b"));
    assert_eq!(snap.model_role, Some(ModelRole::Code));
    coord.shutdown().await;

    for _ in 0..25 {
        let fast = GpuCoordinator::new(sample_registry(tmp.path()), Arc::new(MockBackend::new(0)));
        tokio::time::timeout(Duration::from_secs(2), fast.shutdown())
            .await
            .expect("GpuCoordinator::shutdown deadlocked on immediate shutdown");
    }
}

#[test]
fn draft_model_path_preserves_case_and_omitted_for_vision_mmproj() {
    let tmp = TempDirGuard::new("draft_case");
    let toml = r#"
[runtime]
draft_model_path = "./MyDraftModel.GGUF"

[models.vision]
id = "qwen2.5-vl-7b"
model_path = "./vl.gguf"
mmproj_path = "./mmproj.gguf"
"#;
    let cfg = LlmRuntimeConfig::from_toml_str(toml, tmp.path(), None).unwrap();
    let draft = cfg.draft_model_path.as_ref().unwrap().to_string_lossy();
    assert!(
        draft.contains("MyDraftModel.GGUF"),
        "expected preserved case in draft_model_path, got {draft}"
    );
    let sup = LlamaServerSupervisor::new(cfg.clone());
    let args = sup.build_llama_args(cfg.registry.vision.as_ref().unwrap(), 18081);
    assert!(
        !args.iter().any(|a| a == "--spec-draft-model"),
        "vision model with mmproj must not receive --spec-draft-model: {args:?}"
    );
}

#[tokio::test]
async fn sse_stream_handles_split_utf8_chunks_and_errors_on_empty_stream() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let split_app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let mut c1 = br#"data: {"model":"m","choices":[{"delta":{"content":""#.to_vec();
            c1.extend_from_slice(&[0xE2, 0x82]);
            let mut c2 = vec![0xAC];
            c2.extend_from_slice(br#""}}]}"#);
            c2.extend_from_slice(b"\n\ndata: [DONE]\n\n");
            let chunks = vec![Ok::<_, std::convert::Infallible>(c1), Ok(c2)];
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream::iter(chunks)))
                .unwrap()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, split_app).await;
    });

    let client = OpenAiCompatClient::new();
    let resp = client
        .stream_complete(
            &format!("http://{addr}"),
            "m",
            &[ChatMessage::new(ChatRole::User, "euro")],
            &CompletionOptions::default(),
            None,
        )
        .await
        .unwrap();
    server.abort();
    assert_eq!(resp.content, "€");

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let empty_app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let h = Arc::clone(&hits_srv);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::empty())
                    .unwrap()
            }
        }),
    );
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let server2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, empty_app).await;
    });
    let err = client
        .stream_complete(
            &format!("http://{addr2}"),
            "m",
            &[ChatMessage::new(ChatRole::User, "empty")],
            &CompletionOptions::default(),
            None,
        )
        .await
        .expect_err("empty SSE stream must return an error without silent replay");
    server2.abort();
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "must not double-POST on {err}"
    );
}

#[test]
fn sha_cache_concurrent_saves_do_not_fail_on_shared_tmp() {
    let tmp = TempDirGuard::new("concurrent_sha");
    let data_dir = tmp.path().join("data");
    let files: Vec<PathBuf> = (0..8)
        .map(|i| {
            let p = tmp.path().join(format!("f_{i}.bin"));
            fs::write(&p, format!("payload-{i}").as_bytes()).unwrap();
            p
        })
        .collect();

    std::thread::scope(|s| {
        for f in &files {
            let dir = &data_dir;
            s.spawn(move || {
                let store = ShaCacheStore::in_data_dir(dir);
                for _ in 0..5 {
                    store.verify_file(f, None, None).unwrap();
                }
            });
        }
    });
}

#[test]
fn tif_attachment_not_routed_to_unsupported_vision() {
    assert_ne!(
        route_task(
            "check file",
            &["scan.tif".into()],
            Some(ModelRole::Reasoning)
        ),
        TaskKind::Vision
    );
}

#[tokio::test]
async fn supervisor_early_process_exit_returns_unavailable() {
    let tmp = TempDirGuard::new("sup_early_exit");
    let model_path = tmp.path().join("fake.gguf");
    fs::write(&model_path, b"gguf").unwrap();
    let bin = if cfg!(windows) {
        PathBuf::from(r"C:\Windows\System32\where.exe")
    } else {
        PathBuf::from("/usr/bin/false")
    };
    if !bin.is_file() {
        return;
    }
    let cfg = LlmRuntimeConfig {
        data_dir: tmp.path().join("data"),
        llama_server_bin: Some(bin),
        llama_server_sha256: None,
        context_size: 2048,
        code_context_window: 16384,
        parallel_slots: 1,
        gpu_layers: 0,
        vlm_image_min_tokens: 1024,
        cache_prompt: true,
        draft_model_path: None,
        startup_timeout_ms: 5000,
        registry: ModelRegistry {
            code: Some(ModelEntry {
                id: "test-code".into(),
                role: ModelRole::Code,
                model_path,
                size_bytes: None,
                sha256: None,
                mmproj_path: None,
                mmproj_size_bytes: None,
                mmproj_sha256: None,
                supports_thinking: false,
            }),
            reasoning: None,
            vision: None,
            extra: Vec::new(),
        },
    };
    let sup = LlamaServerSupervisor::new(cfg.clone());
    let err = sup
        .ensure_loaded(cfg.registry.code.as_ref().unwrap())
        .await
        .expect_err("early-exiting llama-server binary must report Unavailable");
    assert!(matches!(err, SovereignError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn extra_gemma4_model_supports_thinking_request_and_sse_streaming() {
    let tmp = TempDirGuard::new("gemma4_model");
    fs::write(tmp.path().join("gemma4.gguf"), b"fake weights").unwrap();
    let toml_cfg = r#"
[[models.extra]]
id = "gemma4:e2b"
role = "reasoning"
model_path = "gemma4.gguf"
"#;
    let parsed = LlmRuntimeConfig::from_toml_str(toml_cfg, tmp.path(), None).unwrap();
    let entry = parsed.registry.resolve_by_id("gemma4:e2b").unwrap();
    assert!(entry.supports_thinking);
    assert_eq!(entry.role, ModelRole::Reasoning);

    let opts = CompletionOptions {
        enable_thinking: Some(true),
        ..CompletionOptions::default()
    };
    let body = OpenAiCompatClient::build_request_body(
        "gemma4:e2b",
        &[ChatMessage::new(ChatRole::User, "Hello")],
        &opts,
        true,
    );
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);

    let mut asm = OpenAiSseAssembler::default();
    let (tok1, think1) = asm
        .push_payload_with_thinking(r#"{"choices":[{"delta":{"reasoning_content":"Step 1."}}]}"#)
        .unwrap();
    assert_eq!(tok1, None);
    assert_eq!(think1.as_deref(), Some("Step 1."));
    let (tok2, think2) = asm
        .push_payload_with_thinking(r#"{"choices":[{"delta":{"content":"Answer."}}]}"#)
        .unwrap();
    assert_eq!(tok2.as_deref(), Some("Answer."));
    assert_eq!(think2, None);

    let coord = GpuCoordinator::new(parsed.registry.clone(), Arc::new(MockBackend::new(0)));
    let loaded = coord.load_model("gemma4:e2b").await.unwrap();
    assert_eq!(loaded.id, "gemma4:e2b");
    assert!(loaded.supports_thinking);
    assert!(loaded.resident);
    assert_eq!(coord.status().model_resident.as_deref(), Some("gemma4:e2b"));
}
async fn spawn_malformed_tool_json_server() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|axum::Json(request): axum::Json<serde_json::Value>| async move {
            let prompt = request["messages"][0]["content"].as_str().unwrap_or_default();
            let content = if prompt == "truncated" {
                r#"{"name": "code_edit", "arguments": { ..."#.to_owned()
            } else {
                r#"{"name": "code_edit", "arguments": {"path": "src/main.rs", "new_text": "let c = \'X\';"}}"#.to_owned()
            };

            if request["stream"].as_bool().unwrap_or(false) {
                let payload = serde_json::json!({
                    "model": "mock",
                    "choices": [{"delta": {"content": content}}],
                });
                let mut chunks = vec![Ok::<_, std::convert::Infallible>(
                    format!("data: {payload}\n\n"),
                )];
                if prompt != "truncated" {
                    chunks.push(Ok("data: [DONE]\n\n".to_owned()));
                }
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(stream::iter(chunks)))
                    .unwrap()
            } else {
                let payload = serde_json::json!({
                    "model": "mock",
                    "choices": [{
                        "message": {"content": content},
                        "finish_reason": "stop",
                    }],
                });
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), server)
}

fn code_edit_tool_options() -> CompletionOptions {
    CompletionOptions {
        tools: vec![sovereign_llm::ToolDefinition::function(
            "code_edit",
            "edit a file",
            serde_json::json!({"type": "object"}),
        )],
        ..CompletionOptions::default()
    }
}

#[tokio::test]
async fn nonstreaming_invalid_embedded_tool_json_returns_malformed_arguments() {
    let (base_url, server) = spawn_malformed_tool_json_server().await;
    let client = OpenAiCompatClient::new();
    let err = client
        .complete(
            &base_url,
            "mock",
            &[ChatMessage::new(ChatRole::User, "nonstream")],
            &code_edit_tool_options(),
        )
        .await
        .expect_err("invalid fallback tool JSON must be rejected, not returned as chat text");
    server.abort();

    let message = err.to_string();
    assert!(message.contains("malformed_arguments"), "{message}");
    assert!(
        message.contains("invalid JSON arguments for tool 'code_edit'"),
        "{message}"
    );
}

#[tokio::test]
async fn streaming_invalid_embedded_tool_json_is_suppressed_and_returns_error() {
    let (base_url, server) = spawn_malformed_tool_json_server().await;
    let client = OpenAiCompatClient::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let result = client
        .stream_complete(
            &base_url,
            "mock",
            &[ChatMessage::new(ChatRole::User, "stream-invalid")],
            &code_edit_tool_options(),
            Some(tx),
        )
        .await;
    server.abort();

    let mut visible = String::new();
    while let Ok(chunk) = rx.try_recv() {
        if let StreamChunk::Token(token) = chunk {
            visible.push_str(&token);
        }
    }
    assert!(
        !visible.contains("code_edit") && !visible.contains("arguments"),
        "raw tool JSON leaked to streamed text: {visible}"
    );
    let err = result.expect_err("invalid tool JSON should trigger a model retry error");
    assert!(err.to_string().contains("malformed_arguments"), "{err}");
}

#[tokio::test]
async fn truncated_embedded_tool_json_at_stream_eof_is_suppressed_and_returns_error() {
    let (base_url, server) = spawn_malformed_tool_json_server().await;
    let client = OpenAiCompatClient::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let result = client
        .stream_complete(
            &base_url,
            "mock",
            &[ChatMessage::new(ChatRole::User, "truncated")],
            &code_edit_tool_options(),
            Some(tx),
        )
        .await;
    server.abort();

    let mut visible = String::new();
    while let Ok(chunk) = rx.try_recv() {
        if let StreamChunk::Token(token) = chunk {
            visible.push_str(&token);
        }
    }
    assert!(
        !visible.contains("code_edit") && !visible.contains("arguments"),
        "truncated tool JSON leaked to streamed text: {visible}"
    );
    let err = result.expect_err("truncated tool JSON should trigger a model retry error");
    assert!(err.to_string().contains("malformed_arguments"), "{err}");
}

#[tokio::test]
async fn configured_models_report_disk_availability_and_missing_load_fails_early() {
    let tmp = TempDirGuard::new("model_availability");
    let backend = Arc::new(MockBackend::new(0));
    let coord = GpuCoordinator::new(sample_registry(tmp.path()), backend.clone());

    let models = coord.configured_models();
    let coder = models.iter().find(|model| model.id == "qwen2.5-coder-7b").unwrap();
    assert!(!coder.available);
    assert!(coder
        .missing_reason
        .as_deref()
        .unwrap()
        .contains("Model weights missing on disk"));

    let err = coord
        .load_model("qwen2.5-coder-7b")
        .await
        .expect_err("missing weights must be rejected before starting the backend");
    assert!(matches!(err, SovereignError::Unavailable(_)), "{err:?}");
    assert!(err.to_string().contains("Model weights missing on disk"));
    assert!(backend.state.lock().unwrap().events.is_empty());

    let coder_path = tmp.path().join("coder.gguf");
    fs::write(&coder_path, b"fake weights").unwrap();
    let coder = coord
        .configured_models()
        .into_iter()
        .find(|model| model.id == "qwen2.5-coder-7b")
        .unwrap();
    assert!(coder.available);
    assert!(coder.missing_reason.is_none());
    let coder_json = serde_json::to_value(&coder).unwrap();
    assert_eq!(coder_json["available"], true);
    assert!(coder_json.get("missing_reason").is_none());

    fs::write(tmp.path().join("vl.gguf"), b"fake weights").unwrap();
    let vision = coord
        .configured_models()
        .into_iter()
        .find(|model| model.id == "qwen2.5-vl-7b")
        .unwrap();
    assert!(!vision.available);
    assert!(vision
        .missing_reason
        .as_deref()
        .unwrap()
        .contains("Multimodal projector missing on disk"));

    fs::write(tmp.path().join("mmproj.gguf"), b"fake projector").unwrap();
    let vision = coord
        .configured_models()
        .into_iter()
        .find(|model| model.id == "qwen2.5-vl-7b")
        .unwrap();
    assert!(vision.available);
    assert!(vision.missing_reason.is_none());

    let old_payload = serde_json::json!({
        "id": "old-daemon-model",
        "role": "code",
        "has_mmproj": false,
        "resident": false,
        "size_bytes": null,
    });
    let old_info: sovereign_llm::ConfiguredModelInfo =
        serde_json::from_value(old_payload).unwrap();
    assert!(!old_info.available);
    assert!(old_info.missing_reason.is_none());
}

struct FixedVramProbe(Mutex<Option<VramSnapshot>>);

#[async_trait]
impl VramProbe for FixedVramProbe {
    async fn snapshot(&self) -> Option<VramSnapshot> {
        *self.0.lock().unwrap()
    }
}

struct TracingCapture(Arc<Mutex<Vec<String>>>);
struct StringVisitor(String);

impl tracing::field::Visit for StringVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        self.0.push_str(&format!("{}={:?}", field.name(), value));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        self.0.push_str(&format!("{}={}", field.name(), value));
    }
}

impl tracing::Subscriber for TracingCapture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut vis = StringVisitor(String::new());
        event.record(&mut vis);
        self.0.lock().unwrap().push(vis.0);
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

struct FakeSupervisorBackend {
    events: Mutex<Vec<String>>,
    resident: Mutex<Option<ResidentModelInfo>>,
}

impl FakeSupervisorBackend {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            resident: Mutex::new(None),
        }
    }
}

#[async_trait]
impl LlmBackend for FakeSupervisorBackend {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
        self.ensure_loaded_with_caller(model, None).await
    }

    async fn ensure_loaded_with_caller(
        &self,
        model: &ModelEntry,
        caller: Option<&str>,
    ) -> Result<()> {
        let mut guard = self.resident.lock().unwrap();
        let prev_id = guard.as_ref().map(|prev| prev.model_id.clone());
        match prev_id {
            Some(ref prev) if prev != &model.id => {
                log_model_swap(prev, &model.id, caller);
                let mut ev = self.events.lock().unwrap();
                ev.push(format!("stop:{prev}"));
                ev.push(format!("start:{}", model.id));
            }
            None => {
                self.events.lock().unwrap().push(format!("start:{}", model.id));
            }
            Some(_) => {}
        }
        *guard = Some(ResidentModelInfo {
            model_id: model.id.clone(),
            role: model.role,
        });
        Ok(())
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        _messages: &[ChatMessage],
        opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        self.ensure_loaded_with_caller(model, opts.caller.as_deref())
            .await?;
        self.events
            .lock()
            .unwrap()
            .push(format!("run:{}:{}", model.id, opts.caller.as_deref().unwrap_or("none")));
        Ok(CompletionResponse {
            content: format!("ok:{}", model.id),
            tool_calls: Vec::new(),
            model: model.id.clone(),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let resp = self.complete(model, messages, opts).await?;
        if let Some(sender) = tx {
            let _ = sender.send(StreamChunk::Token(resp.content.clone()));
            let _ = sender.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> Result<()> {
        *self.resident.lock().unwrap() = None;
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        self.resident.lock().unwrap().clone()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn s1_vram_aware_coordinator_shares_single_model_on_8gb_and_logs_swaps_with_caller() {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let _sub = tracing::subscriber::set_default(TracingCapture(Arc::clone(&logs)));

    let reasoning_entry = ModelEntry {
        id: "qwen2.5-7b-instruct".into(),
        role: ModelRole::Reasoning,
        model_path: PathBuf::from("qwen2.5-7b-instruct.gguf"),
        size_bytes: Some(4_683_074_240),
        sha256: None,
        mmproj_path: None,
        mmproj_size_bytes: None,
        mmproj_sha256: None,
        supports_thinking: false,
    };
    let code_entry = ModelEntry {
        id: "qwen2.5-coder-7b".into(),
        role: ModelRole::Code,
        model_path: PathBuf::from("qwen2.5-coder-7b.gguf"),
        size_bytes: Some(4_683_073_536),
        sha256: None,
        mmproj_path: None,
        mmproj_size_bytes: None,
        mmproj_sha256: None,
        supports_thinking: false,
    };
    let reg = ModelRegistry {
        reasoning: Some(reasoning_entry.clone()),
        code: Some(code_entry.clone()),
        vision: Some(ModelEntry {
            id: "qwen2.5-vl-7b".into(),
            role: ModelRole::Vision,
            model_path: PathBuf::from("qwen2.5-vl-7b.gguf"),
            size_bytes: Some(4_683_072_384),
            sha256: None,
            mmproj_path: Some(PathBuf::from("mmproj.gguf")),
            mmproj_size_bytes: Some(1_354_163_040),
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        extra: Vec::new(),
    };

    // Real 8 GB card cannot hold two ~4.68 GB models + KV caches; 24 GB card can.
    assert!(!can_hold_dual_models(
        Some(VramSnapshot {
            used_mb: 500,
            total_mb: 8192,
        }),
        &reasoning_entry,
        &code_entry,
        16_384,
        false,
    ));
    assert!(can_hold_dual_models(
        Some(VramSnapshot {
            used_mb: 500,
            total_mb: 24_576,
        }),
        &reasoning_entry,
        &code_entry,
        16_384,
        false,
    ));

    let vram_probe = Arc::new(FixedVramProbe(Mutex::new(Some(VramSnapshot {
        used_mb: 500,
        total_mb: 8192,
    }))));
    let backend = Arc::new(FakeSupervisorBackend::new());
    let coord = GpuCoordinator::new_with_vram(
        reg.clone(),
        Arc::clone(&backend) as Arc<dyn LlmBackend>,
        16_384,
        vram_probe.clone(),
    );

    let msg = |text: &str| vec![ChatMessage::new(ChatRole::User, text)];
    let ring_opts = CompletionOptions {
        caller: Some("ring:rr_1".to_owned()),
        ..CompletionOptions::default()
    };
    let code_opts = CompletionOptions {
        caller: Some("code:cs_1".to_owned()),
        ..CompletionOptions::default()
    };

    let r1 = coord
        .complete(ModelRole::Reasoning, JobPriority::Interactive, msg("ring 1"), ring_opts.clone())
        .await
        .unwrap();
    let c1 = coord
        .complete(ModelRole::Code, JobPriority::Interactive, msg("code 1"), code_opts)
        .await
        .unwrap();
    let r2 = coord
        .complete(ModelRole::Reasoning, JobPriority::Interactive, msg("ring 2"), ring_opts.clone())
        .await
        .unwrap();

    assert_eq!(r1.model, "qwen2.5-7b-instruct");
    assert_eq!(c1.model, "qwen2.5-coder-7b", "ModelRole::Code must resolve to its requested model");
    assert_eq!(r2.model, "qwen2.5-7b-instruct");
    assert_eq!(
        backend
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.starts_with("stop:"))
            .count(),
        2,
        "Reasoning -> Code -> Reasoning performs 2 explicit swaps with no silent role hijack: {:?}",
        backend.events.lock().unwrap()
    );

    // Explicit model swap logs `previous -> next` with caller, and subsequent Auto Ring returns to Reasoning.
    let tmp = TempDirGuard::new("s1_load");
    let mut reg_disk = reg;
    let coder_path = tmp.path().join("qwen2.5-coder-7b.gguf");
    fs::write(&coder_path, b"weights").unwrap();
    let reason_path = tmp.path().join("qwen2.5-7b-instruct.gguf");
    fs::write(&reason_path, b"weights").unwrap();
    reg_disk.code.as_mut().unwrap().model_path = coder_path;
    reg_disk.reasoning.as_mut().unwrap().model_path = reason_path;

    let backend2 = Arc::new(FakeSupervisorBackend::new());
    let coord2 = GpuCoordinator::new_with_vram(
        reg_disk,
        Arc::clone(&backend2) as Arc<dyn LlmBackend>,
        16_384,
        vram_probe,
    );
    coord2
        .complete(ModelRole::Reasoning, JobPriority::Interactive, msg("warm"), ring_opts.clone())
        .await
        .unwrap();
    coord2.load_model("qwen2.5-coder-7b").await.unwrap();
    let after_load = coord2
        .complete(ModelRole::Reasoning, JobPriority::Interactive, msg("after load"), ring_opts)
        .await
        .unwrap();
    assert_eq!(
        after_load.model, "qwen2.5-7b-instruct",
        "Auto Ring Reasoning must NOT be silently hijacked onto qwen2.5-coder-7b"
    );
    assert_eq!(
        backend2
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.starts_with("stop:"))
            .count(),
        2,
        "Expected 2 swaps (explicit load_model to coder + back to reasoning): {:?}",
        backend2.events.lock().unwrap()
    );

    let captured = logs.lock().unwrap().join("\n");
    assert!(
        captured.contains("qwen2.5-7b-instruct -> qwen2.5-coder-7b")
            && captured.contains("caller=")
            && captured.contains("api:models_load"),
        "expected supervisor swap log with `previous -> next` and caller, got:\n{captured}"
    );

    coord.shutdown().await;
    coord2.shutdown().await;

    // 24 GB VRAM permits dual slots (`can_add_supervisor_slot` true) and separate Ring/Code models.
    let probe_24 = Arc::new(FixedVramProbe(Mutex::new(Some(VramSnapshot {
        used_mb: 500,
        total_mb: 24_576,
    }))));
    let reg_24 = ModelRegistry {
        reasoning: Some(reasoning_entry.clone()),
        code: Some(code_entry.clone()),
        vision: None,
        extra: Vec::new(),
    };
    assert!(sovereign_llm::can_add_supervisor_slot(
        &[&reasoning_entry],
        &code_entry,
        Some(VramSnapshot {
            used_mb: 5_991,
            total_mb: 24_576,
        }),
        16_384,
    ));
    assert!(!sovereign_llm::can_add_supervisor_slot(
        &[&reasoning_entry],
        &code_entry,
        Some(VramSnapshot {
            used_mb: 5_991,
            total_mb: 8192,
        }),
        16_384,
    ));
    let backend_24 = Arc::new(FakeSupervisorBackend::new());
    let coord_24 = GpuCoordinator::new_with_vram(
        reg_24,
        Arc::clone(&backend_24) as Arc<dyn LlmBackend>,
        16_384,
        probe_24,
    );
    let r24 = coord_24
        .complete(
            ModelRole::Reasoning,
            JobPriority::Interactive,
            msg("ring 24"),
            CompletionOptions {
                caller: Some("ring:rr_24".to_owned()),
                ..CompletionOptions::default()
            },
        )
        .await
        .unwrap();
    let c24 = coord_24
        .complete(
            ModelRole::Code,
            JobPriority::Interactive,
            msg("code 24"),
            CompletionOptions {
                caller: Some("code:cs_24".to_owned()),
                ..CompletionOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(r24.model, "qwen2.5-7b-instruct");
    assert_eq!(c24.model, "qwen2.5-coder-7b");
    coord_24.shutdown().await;
}
