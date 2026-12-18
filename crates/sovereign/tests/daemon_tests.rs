use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, HOST, ORIGIN};
use sovereign::audit::AuditStore;
use sovereign::config::{IpCidr, SovereignConfig};
use sovereign::server::{
    build_app_state, build_router, check_lan_client_ip, format_ingest_summary,
    generate_session_token, is_allowed_origin, is_loopback_host, run_daemon, AppState,
    TokenFileGuard,
};
use sovereign::services::{build_app_services, build_gpu_coordinator};
use sovereign_agent::{AgentLlm, CoordinatorAgentLlm};
use sovereign_kb::vault::NewUser;
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, JobPriority, LlmBackend, ModelEntry,
    ModelRegistry, ResidentModelInfo, StreamChunk,
};
use sovereign_types::{
    ApprovalRequest, Artifact, ArtifactKind, ChatMessage, ChatRole, KbDocInput, KbStore, ModelRole,
    ToolCall,
};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

struct TempDirGuard {
    dir: PathBuf,
    extra_file: Option<PathBuf>,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_c4_test_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            extra_file: None,
        }
    }

    fn track_cleanup(&mut self, path: PathBuf) {
        self.extra_file = Some(path);
    }

    fn path(&self) -> &std::path::Path {
        &self.dir
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(ref f) = self.extra_file {
            let _ = fs::remove_file(f);
            let _ = fs::remove_file(sovereign_safety::anchor_path_for_key(f));
        }
    }
}

async fn spawn_test_daemon(
    label: &str,
    with_bots: bool,
    with_gui: bool,
) -> (TempDirGuard, String, String, tokio::task::JoinHandle<()>) {
    let (tmp, base, token, _state, handle) =
        spawn_test_daemon_custom(label, with_bots, with_gui, None, None).await;
    (tmp, base, token, handle)
}

async fn spawn_test_daemon_with_gpu(
    label: &str,
    with_bots: bool,
    with_gui: bool,
    gpu: Option<Arc<GpuCoordinator>>,
) -> (TempDirGuard, String, String, tokio::task::JoinHandle<()>) {
    let (tmp, base, token, _state, handle) =
        spawn_test_daemon_custom(label, with_bots, with_gui, gpu, None).await;
    (tmp, base, token, handle)
}

async fn spawn_test_daemon_custom(
    label: &str,
    with_bots: bool,
    with_gui: bool,
    gpu: Option<Arc<GpuCoordinator>>,
    llm_override: Option<Arc<dyn AgentLlm>>,
) -> (
    TempDirGuard,
    String,
    String,
    AppState,
    tokio::task::JoinHandle<()>,
) {
    let mut tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("space data dir");
    let bots_dir = tmp.path().join("bots");
    let web_gui_dist = tmp.path().join("web-gui").join("dist");
    let workspace_root = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();

    if with_bots {
        fs::create_dir_all(&bots_dir).unwrap();
        fs::write(
            bots_dir.join("lead.toml"),
            r#"id = "lead"
name = "Ring Lead"
description = "Coordinates deliverables"
model_role = "reasoning"
tools = ["kb_search", "read_file", "write_file", "make_xlsx"]
system_prompt = "Coordinate safely."
"#,
        )
        .unwrap();
        fs::write(
            bots_dir.join("analyst.toml"),
            r#"id = "analyst"
name = "Plant Analyst"
description = "Checks vibration thresholds"
model_role = "reasoning"
tools = ["kb_search", "verify_calculation"]
system_prompt = "Analyse telemetry."
"#,
        )
        .unwrap();
    }

    if with_gui {
        fs::create_dir_all(&web_gui_dist).unwrap();
        fs::write(
            web_gui_dist.join("index.html"),
            "<!doctype html><html><body><div id=\"root\">MAOS Sovereign</div></body></html>",
        )
        .unwrap();
    }

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./space data dir\"\nweb_gui_dist = \"./web-gui/dist\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    audit
        .append(serde_json::json!({ "kind": "test_boot" }))
        .unwrap();
    let mut services = build_app_services(&cfg, audit, llm_override).unwrap();
    services.gpu = gpu;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (tmp, format!("http://{addr}"), token, state, handle)
}

#[test]
fn host_and_origin_validation_rules() {
    assert!(is_loopback_host("127.0.0.1:7341", 7341));
    assert!(is_loopback_host("localhost:7341", 7341));
    assert!(is_loopback_host("localhost", 7341));
    assert!(is_loopback_host("[::1]:7341", 7341));
    assert!(!is_loopback_host("127.0.0.1:9999", 7341));
    assert!(!is_loopback_host("evil.example:7341", 7341));

    assert!(is_allowed_origin("http://127.0.0.1:7341"));
    assert!(is_allowed_origin("http://localhost:5173"));
    assert!(is_allowed_origin("tauri://localhost"));
    assert!(is_allowed_origin("http://tauri.localhost"));
    assert!(!is_allowed_origin("https://evil.example"));
    assert!(!is_allowed_origin("null"));
}

#[test]
fn audit_store_detects_tamper_truncation_key_loss_and_preserves_monotonic_seq() {
    let mut tmp = TempDirGuard::new("audit with spaces");
    let key_path;
    {
        let audit = AuditStore::open(tmp.path()).unwrap();
        key_path = audit.key_path().to_path_buf();
        tmp.track_cleanup(key_path.clone());
        let e0 = audit
            .append(serde_json::json!({"kind": "boot", "api_key": "sk-secret999999"}))
            .unwrap();
        let e1 = audit.append(serde_json::json!({"kind": "ingest"})).unwrap();
        assert_eq!(e0.seq, 0);
        assert_eq!(e0.event["api_key"], sovereign_safety::REDACTED_MARKER);
        assert!(!e0.event.to_string().contains("sk-secret999999"));
        assert_eq!(e1.seq, 1);
        assert!(audit.verify().ok);
        assert!(audit.verify_incremental().ok);
    }

    // Reopen and ensure seq increments monotonically to 2
    {
        let audit = AuditStore::open(tmp.path()).unwrap();
        let e2 = audit.append(serde_json::json!({"kind": "search"})).unwrap();
        assert_eq!(e2.seq, 2);
        let vr = audit.verify();
        assert!(vr.ok);
        assert_eq!(vr.checked_events, 3);
    }

    // Tail truncation: remove last line while audit.head still expects count=3
    let jsonl = tmp.path().join("audit.jsonl");
    let content = fs::read_to_string(&jsonl).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 3);
    fs::write(&jsonl, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
    let audit = AuditStore::open(tmp.path()).unwrap();
    let truncated = audit.verify();
    assert!(!truncated.ok);
    assert_eq!(
        truncated.status,
        sovereign_safety::AuditVerifyStatus::Tampered
    );
    assert!(truncated.error.unwrap_or_default().contains("truncation"));

    // Mid-file tamper
    let tampered_line0 = lines[0].replace("boot", "evil");
    fs::write(
        &jsonl,
        format!("{tampered_line0}\n{}\n{}\n", lines[1], lines[2]),
    )
    .unwrap();
    let tampered = audit.verify();
    assert!(!tampered.ok);
    assert_eq!(
        tampered.status,
        sovereign_safety::AuditVerifyStatus::Tampered
    );

    // Key loss is reported distinctly as KeyMissing
    fs::write(&jsonl, &content).unwrap();
    drop(audit);
    fs::remove_file(&key_path).unwrap();
    let missing_audit = AuditStore::open(tmp.path()).unwrap();
    let missing = missing_audit.verify();
    assert!(!missing.ok);
    assert_eq!(
        missing.status,
        sovereign_safety::AuditVerifyStatus::KeyMissing
    );
}

#[test]
fn token_guard_deletes_token_on_drop() {
    let tmp = TempDirGuard::new("tok");
    let tok_path = tmp.path().join("daemon.token");
    {
        let _guard = TokenFileGuard::write_new(tok_path.clone(), "abc123").unwrap();
        assert!(tok_path.is_file());
    }
    assert!(!tok_path.exists());
}

#[tokio::test]
async fn daemon_http_auth_host_origin_kb_audit_and_static_gui() {
    let (tmp, base, token, handle) = spawn_test_daemon("http_api", true, true).await;
    let client = reqwest::Client::new();

    // /api/health unauthenticated
    let health = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), reqwest::StatusCode::OK);
    let health_json: serde_json::Value = health.json().await.unwrap();
    assert_eq!(health_json["status"], "ok");

    // 401 when missing Bearer token
    let unauth = client
        .get(format!("{base}/api/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 403 on foreign Origin
    let bad_origin = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), reqwest::StatusCode::FORBIDDEN);

    // 403 on foreign Host
    let bad_host = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(HOST, "evil.example:7341")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), reqwest::StatusCode::FORBIDDEN);

    // Tauri Origin allowed
    let tauri_ok = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ORIGIN, "tauri://localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(tauri_ok.status(), reqwest::StatusCode::OK);
    let status_json: serde_json::Value = tauri_ok.json().await.unwrap();
    assert!(status_json["model_resident"].is_null());
    assert_eq!(status_json["audit_ok"], true);
    assert_eq!(status_json["kb_mode"], "fts_only");

    // /api/bots returns sorted personas
    let bots_resp = client
        .get(format!("{base}/api/bots"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bots_resp.status(), reqwest::StatusCode::OK);
    let bots_json: serde_json::Value = bots_resp.json().await.unwrap();
    assert_eq!(bots_json["bots"][0]["id"], "lead");
    assert_eq!(bots_json["bots"][1]["id"], "analyst");

    // /api/kb/ingest + /api/kb/search (including space path inside workspace_root and failed_files field)
    let corpus = tmp.path().join("workspace").join("space corpus");
    fs::create_dir_all(&corpus).unwrap();
    fs::write(
        corpus.join("sop_pump_p12.md"),
        "Pump P-12 alarm threshold is 7.1 mm/s RMS vibration.",
    )
    .unwrap();
    let ingest_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": corpus.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(ingest_resp.status(), reqwest::StatusCode::OK);
    let ingest_json: serde_json::Value = ingest_resp.json().await.unwrap();
    assert_eq!(ingest_json["ok"], true);
    assert_eq!(ingest_json["ingested_docs"], 1);
    assert!(ingest_json["failed_files"].is_array());
    assert!(ingest_json["warnings"].is_array());

    let search_resp = client
        .get(format!("{base}/api/kb/search?q=P-12%20vibration&limit=5"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(search_resp.status(), reqwest::StatusCode::OK);
    let search_json: serde_json::Value = search_resp.json().await.unwrap();
    assert_eq!(search_json["hits"].as_array().unwrap().len(), 1);

    // /api/audit & /api/audit/verify
    let verify_resp = client
        .get(format!("{base}/api/audit/verify"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(verify_resp.status(), reqwest::StatusCode::OK);
    let verify_json: serde_json::Value = verify_resp.json().await.unwrap();
    assert_eq!(verify_json["ok"], true);
    assert!(verify_json["checked_events"].as_u64().unwrap() >= 2);

    // /api/netmon
    let netmon_resp = client
        .get(format!("{base}/api/netmon"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(netmon_resp.status(), reqwest::StatusCode::OK);

    // Static / serves web-gui/dist/index.html
    let root_resp = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(root_resp.status(), reqwest::StatusCode::OK);
    assert!(root_resp.text().await.unwrap().contains("MAOS Sovereign"));

    // Stubbed chat/approval/artifact endpoints adhere to contract
    let apr = client
        .post(format!("{base}/api/approvals/apr_missing"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(apr.status(), reqwest::StatusCode::NOT_FOUND);

    let art = client
        .get(format!("{base}/api/artifacts/art_missing"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(art.status(), reqwest::StatusCode::NOT_FOUND);

    handle.abort();
}

#[tokio::test]
async fn daemon_starts_with_empty_roster_when_bots_dir_missing() {
    let (_tmp, base, token, handle) = spawn_test_daemon("missing_bots", false, false).await;
    let client = reqwest::Client::new();
    let bots_resp = client
        .get(format!("{base}/api/bots"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bots_resp.status(), reqwest::StatusCode::OK);
    let bots_json: serde_json::Value = bots_resp.json().await.unwrap();
    assert_eq!(bots_json["bots"].as_array().unwrap().len(), 0);
    handle.abort();
}

#[test]
fn ingest_summary_formatting_matches_e2e_expectation() {
    let text = format_ingest_summary(
        27,
        1,
        &[sovereign_ingest::FailedFile {
            path: PathBuf::from(r"C:\maos\demo\industrial\images\pid_drawing.png"),
            reason: "bad IHDR CRC".to_owned(),
        }],
    );
    assert!(text.contains("Ingested 27 document(s)"));
    assert!(text.contains("failed 1 file(s)"));
    assert!(text.contains("pid_drawing.png"));
}

#[derive(Default)]
struct MockStatusBackend {
    resident: Mutex<Option<ResidentModelInfo>>,
}

#[async_trait]
impl LlmBackend for MockStatusBackend {
    async fn ensure_loaded(&self, model: &ModelEntry) -> sovereign_types::Result<()> {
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
    ) -> sovereign_types::Result<CompletionResponse> {
        *self.resident.lock().unwrap() = Some(ResidentModelInfo {
            model_id: model.id.clone(),
            role: model.role,
        });
        Ok(CompletionResponse {
            content: "ok".to_owned(),
            tool_calls: Vec::new(),
            model: model.id.clone(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        })
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let resp = self.complete(model, messages, opts).await?;
        if let Some(sender) = tx {
            let _ = sender.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> sovereign_types::Result<()> {
        *self.resident.lock().unwrap() = None;
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        self.resident.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn daemon_status_reflects_live_gpu_coordinator_residency_and_role() {
    let registry = ModelRegistry {
        code: Some(ModelEntry {
            id: "qwen2.5-coder-7b".to_owned(),
            role: ModelRole::Code,
            model_path: PathBuf::from("mock-coder.gguf"),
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
    };
    let backend = Arc::new(MockStatusBackend::default());
    let gpu = GpuCoordinator::new(registry, backend);

    let (_tmp, base, token, handle) =
        spawn_test_daemon_with_gpu("gpu_status", false, false, Some(Arc::clone(&gpu))).await;
    let client = reqwest::Client::new();

    // Initially unloaded -> null
    let r0: serde_json::Value = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(r0["model_resident"].is_null());
    assert!(r0["model_role"].is_null());
    assert_eq!(r0["gpu_queue_depth"], 0);

    // After inference -> coder model stays resident with role "code"
    let _ = gpu
        .complete(
            ModelRole::Code,
            JobPriority::Interactive,
            vec![ChatMessage {
                role: ChatRole::User,
                content: "hi".to_owned(),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            CompletionOptions::default(),
        )
        .await
        .unwrap();

    let r1: serde_json::Value = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["model_resident"], "qwen2.5-coder-7b");
    assert_eq!(r1["model_role"], "code");

    // After shutdown -> unloaded again
    gpu.shutdown().await;
    let r2: serde_json::Value = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(r2["model_resident"].is_null());
    assert!(r2["model_role"].is_null());

    handle.abort();
}

struct MockChatLlm {
    steps: Mutex<VecDeque<CompletionResponse>>,
}

impl MockChatLlm {
    fn new(steps: Vec<CompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
        })
    }
}

#[async_trait]
impl AgentLlm for MockChatLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let resp = self.steps.lock().unwrap().pop_front().ok_or_else(|| {
            sovereign_types::SovereignError::Internal("no more mock steps".into())
        })?;
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

fn parse_sse_frame(frame: &str) -> Option<(String, serde_json::Value)> {
    let mut ev_name = "message".to_owned();
    let mut data_lines = Vec::new();
    for line in frame.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("event:") {
            ev_name = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_owned());
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    let val = serde_json::from_str(&data_lines.join("\n")).ok()?;
    Some((ev_name, val))
}

#[tokio::test]
async fn daemon_chat_sse_approval_artifact_download_and_disconnect() {
    let llm = MockChatLlm::new(vec![
        // Run 1 step 1: write_file + make_xlsx
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "tc_write".into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/p12_report.md",
                        "content": "P-12 verified note"
                    }),
                },
                ToolCall {
                    id: "tc_xlsx".into(),
                    name: "make_xlsx".into(),
                    arguments: serde_json::json!({
                        "filename": "p12_vibrations",
                        "sheet_name": "P12",
                        "headers": ["Point", "RMS"],
                        "rows": [["DE", 4.12]]
                    }),
                },
            ],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        // Run 1 step 2: final streamed answer
        CompletionResponse {
            content: "Deliverables ready.".into(),
            tool_calls: Vec::new(),
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
        // Run 2 step 1: approval wait that client will disconnect from
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_disc".into(),
                name: "write_file".into(),
                arguments: serde_json::json!({
                    "path": "notes/should_not_exist.md",
                    "content": "aborted"
                }),
            }],
            model: "qwen2.5-coder-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
    ]);

    let (tmp, base, token, state, handle) =
        spawn_test_daemon_custom("c4_full_sse", true, false, None, Some(llm)).await;
    let client = reqwest::Client::new();

    // 1. Streaming SSE /api/chat with 2 interactive approvals and 1 .xlsx artifact download
    let resp = client
        .post(format!("{base}/api/chat"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({
            "bot": "lead",
            "message": "Write note and xlsx",
            "attachments": []
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut seen_events = Vec::new();
    let mut artifact_id = None;
    let mut done_audit_seq = None;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.unwrap();
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find("\n\n") {
            let frame = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            if let Some((ev_name, data)) = parse_sse_frame(&frame) {
                seen_events.push(ev_name.clone());
                match ev_name.as_str() {
                    "approval_required" => {
                        let apr_id = data["id"].as_str().unwrap().to_owned();
                        let apr_res = client
                            .post(format!("{base}/api/approvals/{apr_id}"))
                            .header(AUTHORIZATION, format!("Bearer {token}"))
                            .json(&serde_json::json!({ "allow": true }))
                            .send()
                            .await
                            .unwrap();
                        assert_eq!(apr_res.status(), reqwest::StatusCode::OK);
                        let apr_json: serde_json::Value = apr_res.json().await.unwrap();
                        assert_eq!(apr_json["decision"], "allowed");
                    }
                    "artifact" => {
                        artifact_id = data["id"].as_str().map(ToOwned::to_owned);
                    }
                    "done" => {
                        done_audit_seq = data["audit_seq"].as_u64();
                    }
                    _ => {}
                }
            }
        }
    }

    assert!(seen_events.contains(&"tool_call".to_owned()));
    assert!(seen_events.contains(&"approval_required".to_owned()));
    assert!(seen_events.contains(&"artifact".to_owned()));
    assert!(seen_events.contains(&"token".to_owned()));
    assert!(seen_events.contains(&"done".to_owned()));
    assert!(done_audit_seq.unwrap() > 0);
    assert!(tmp
        .path()
        .join("workspace")
        .join("notes")
        .join("p12_report.md")
        .is_file());

    // Download generated .xlsx by ID and ensure traversal returns 404
    let art_id = artifact_id.expect("artifact ID must be emitted");
    let dl = client
        .get(format!("{base}/api/artifacts/{art_id}"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(dl.status(), reqwest::StatusCode::OK);
    let ct = dl
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(ct.contains("spreadsheetml"));
    let xlsx_bytes = dl.bytes().await.unwrap();
    assert_eq!(&xlsx_bytes[..2], b"PK");

    let bad_dl = client
        .get(format!("{base}/api/artifacts/..%2Fkb.sqlite"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_dl.status(), reqwest::StatusCode::NOT_FOUND);

    // 2. SSE disconnect mid-approval cancels wait cleanly and leaves no pending approval or written file
    let resp2 = client
        .post(format!("{base}/api/chat"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({
            "bot": "lead",
            "message": "Write aborted note",
            "attachments": []
        }))
        .send()
        .await
        .unwrap();
    let mut stream2 = resp2.bytes_stream();
    let mut buf2 = String::new();
    'wait_approval: while let Some(chunk_res) = stream2.next().await {
        let chunk = chunk_res.unwrap();
        buf2.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf2.find("\n\n") {
            let frame = buf2[..pos].to_owned();
            buf2 = buf2[pos + 2..].to_owned();
            if let Some((ev_name, _)) = parse_sse_frame(&frame) {
                if ev_name == "approval_required" {
                    break 'wait_approval;
                }
            }
        }
    }
    drop(stream2);

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(state.approvals.pending_count(), 0);
    assert!(!tmp
        .path()
        .join("workspace")
        .join("notes")
        .join("should_not_exist.md")
        .exists());
    assert!(state.audit.verify().ok);

    handle.abort();
}

#[tokio::test]
async fn ingest_confinement_rejects_foreign_and_data_paths_allows_ingest_roots_and_returns_409_when_busy(
) {
    let mut tmp = TempDirGuard::new("ingest_conf");
    let data_dir = tmp.path().join("data");
    let workspace = tmp.path().join("workspace");
    let extra_root = tmp.path().join("plant_archive");
    let foreign_dir = tmp.path().join("foreign_secrets");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&extra_root).unwrap();
    fs::create_dir_all(&foreign_dir).unwrap();

    fs::write(data_dir.join("daemon.token"), "secret-tok\n").unwrap();
    fs::write(foreign_dir.join("private.txt"), "private ssh key").unwrap();
    fs::write(
        extra_root.join("p12_extra.txt"),
        "Pump P-12 extra archive measurement 4.6 mm/s.",
    )
    .unwrap();

    let extra_escaped = extra_root.to_string_lossy().replace('\\', "/");
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\ningest_roots = [\"{extra_escaped}\"]\n"
        ),
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    let services = build_app_services(&cfg, audit, None).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Foreign path outside workspace_root & ingest_roots -> 403
    let foreign_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": foreign_dir.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 2. Protected data_dir path -> 403
    let data_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": data_dir.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(data_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 3. Path traversal escape -> 403
    let trav_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": "../foreign_secrets" }))
        .send()
        .await
        .unwrap();
    assert_eq!(trav_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 4. Configured ingest_roots path -> 200 OK
    let ok_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": extra_root.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);

    // 5. Concurrent ingest while semaphore is held -> 409 Conflict
    let permit = state.ingest_semaphore.clone().try_acquire_owned().unwrap();
    let busy_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": extra_root.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(busy_resp.status(), reqwest::StatusCode::CONFLICT);
    drop(permit);

    handle.abort();
}

#[tokio::test]
async fn lan_mode_requires_cidrs_and_enforces_client_ip_allowlist() {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    // Unit checks on IPv4 & IPv6 CIDR parsing/containment
    let v4 = IpCidr::parse("192.168.10.0/24").unwrap();
    assert!(v4.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 10, 42))));
    assert!(!v4.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 11, 1))));
    let v6 = IpCidr::parse("fd00:1234::/32").unwrap();
    assert!(v6.contains(IpAddr::V6("fd00:1234::55".parse::<Ipv6Addr>().unwrap())));
    assert!(!v6.contains(IpAddr::V6("fd00:9999::1".parse::<Ipv6Addr>().unwrap())));
    assert!(!check_lan_client_ip(&[], IpAddr::V4(Ipv4Addr::LOCALHOST)));

    // 1. run_daemon refuses --lan when lan_allowed_cidrs is empty
    let mut tmp = TempDirGuard::new("lan_cidr");
    let data_dir = tmp.path().join("data");
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let cfg_empty = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg_empty.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    let services_empty = build_app_services(&cfg_empty, Arc::clone(&audit), None).unwrap();
    let deny_err = run_daemon(cfg_empty, true, Some(0), services_empty)
        .await
        .unwrap_err();
    assert!(matches!(
        deny_err,
        sovereign_types::SovereignError::PolicyDenied(_)
    ));

    // 2. Real TCP server in lan_mode rejects loopback client when only 10.0.0.0/8 is allowed
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nlan_allowed_cidrs = [\"10.0.0.0/8\"]\n",
    )
    .unwrap();
    let cfg_block = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let services_block = build_app_services(&cfg_block, Arc::clone(&audit), None).unwrap();
    let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let tok1 = generate_session_token();
    let st1 = build_app_state(cfg_block, tok1.clone(), true, addr1.port(), services_block);
    let app1 = build_router(st1);
    let h1 = tokio::spawn(async move {
        let _ = axum::serve(
            listener1,
            app1.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let blocked = client
        .get(format!("http://{addr1}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {tok1}"))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), reqwest::StatusCode::FORBIDDEN);
    h1.abort();

    // 3. Real TCP server in lan_mode allows client when 127.0.0.0/8 is in lan_allowed_cidrs
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nlan_allowed_cidrs = [\"127.0.0.0/8\", \"192.168.1.0/24\"]\n",
    )
    .unwrap();
    let cfg_allow = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let services_allow = build_app_services(&cfg_allow, audit, None).unwrap();
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let tok2 = generate_session_token();
    let st2 = build_app_state(cfg_allow, tok2.clone(), true, addr2.port(), services_allow);
    let app2 = build_router(st2);
    let h2 = tokio::spawn(async move {
        let _ = axum::serve(
            listener2,
            app2.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let allowed = client
        .get(format!("http://{addr2}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {tok2}"))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), reqwest::StatusCode::OK);
    h2.abort();
}

#[test]
fn config_rejects_overlapping_data_dir_and_workspace_root() {
    let tmp = TempDirGuard::new("cfg_overlap");
    let ws = tmp.path().join("workspace");
    let inside_ws = ws.join("data");
    let inside_data = tmp.path().join("data_parent").join("nested_ws");
    fs::create_dir_all(&inside_ws).unwrap();
    fs::create_dir_all(&inside_data).unwrap();

    // 1. data_dir inside workspace_root -> PolicyDenied
    let cfg1 = tmp.path().join("inside_ws.toml");
    fs::write(
        &cfg1,
        "[server]\ndata_dir = \"./workspace/data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let err1 = SovereignConfig::load(Some(&cfg1), None).unwrap_err();
    assert!(matches!(
        err1,
        sovereign_types::SovereignError::PolicyDenied(_)
    ));

    // 2. workspace_root inside data_dir -> PolicyDenied
    let cfg2 = tmp.path().join("inside_data.toml");
    fs::write(
        &cfg2,
        "[server]\ndata_dir = \"./data_parent\"\nworkspace_root = \"./data_parent/nested_ws\"\n",
    )
    .unwrap();
    let err2 = SovereignConfig::load(Some(&cfg2), None).unwrap_err();
    assert!(matches!(
        err2,
        sovereign_types::SovereignError::PolicyDenied(_)
    ));

    // 3. data_dir == workspace_root -> PolicyDenied
    let cfg3 = tmp.path().join("same_dir.toml");
    fs::write(
        &cfg3,
        "[server]\ndata_dir = \"./workspace\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let err3 = SovereignConfig::load(Some(&cfg3), None).unwrap_err();
    assert!(matches!(
        err3,
        sovereign_types::SovereignError::PolicyDenied(_)
    ));

    // 4. Sibling directories succeed
    let cfg4 = tmp.path().join("sibling.toml");
    fs::write(
        &cfg4,
        "[server]\ndata_dir = \"./separate_data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let ok_cfg =
        SovereignConfig::load(Some(&cfg4), Some(&tmp.path().join("separate_data"))).unwrap();
    assert!(!sovereign_agent::paths_overlap(
        &ok_cfg.data_dir,
        &ok_cfg.workspace_root
    ));

    // 5. Example resources stay outside a separate workspace.
    let example_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("sovereign.example.toml");
    let isolated_example = tmp.path().join("isolated_example.toml");
    let example_text = fs::read_to_string(example_path).unwrap();
    fs::write(
        &isolated_example,
        example_text.replace("workspace_root = \".\"", "workspace_root = \"./workspace\""),
    )
    .unwrap();
    let example_cfg = SovereignConfig::load(
        Some(&isolated_example),
        Some(&tmp.path().join("explicit_data")),
    )
    .unwrap();
    assert!(!sovereign_agent::paths_overlap(
        &example_cfg.data_dir,
        &example_cfg.workspace_root
    ));
}

#[tokio::test]
async fn status_endpoint_p95_under_50ms_with_10k_audit_events() {
    use std::time::Instant;

    let mut tmp = TempDirGuard::new("status_10k");
    let data_dir = tmp.path().join("data");
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());

    let batch: Vec<serde_json::Value> = (0..10_000u64)
        .map(|seq| serde_json::json!({ "kind": "bench_event", "idx": seq }))
        .collect();
    audit.append_batch(batch).unwrap();
    assert_eq!(audit.verify().checked_events, 10_000);

    let services = build_app_services(&cfg, audit, None).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // Warm VRAM TTL cache and audit watermark on first request, then measure 25 polls.
    let warmup = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(warmup.status(), reqwest::StatusCode::OK);

    let mut samples_ms = Vec::with_capacity(25);
    for _ in 0..25 {
        let t0 = Instant::now();
        let resp = client
            .get(format!("{base}/api/status"))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["audit_ok"], true);
        samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    samples_ms.sort_by(|a, b| a.total_cmp(b));
    let p95_idx = ((samples_ms.len() as f64) * 0.95).ceil() as usize - 1;
    let p95_ms = samples_ms[p95_idx];
    assert!(
        p95_ms < 50.0,
        "GET /api/status p95 with 10k audit events must be < 50 ms, got {p95_ms:.2} ms (samples={samples_ms:?})"
    );

    handle.abort();
}

#[tokio::test]
async fn gui_readonly_endpoints_approvals_artifacts_models_and_kb_status() {
    struct StaticModelBackend;

    #[async_trait]
    impl LlmBackend for StaticModelBackend {
        async fn ensure_loaded(&self, _entry: &ModelEntry) -> sovereign_types::Result<()> {
            Ok(())
        }

        async fn complete(
            &self,
            entry: &ModelEntry,
            _messages: &[ChatMessage],
            _opts: &CompletionOptions,
        ) -> sovereign_types::Result<CompletionResponse> {
            Ok(CompletionResponse {
                content: format!("ok from {}", entry.id),
                tool_calls: Vec::new(),
                model: entry.id.clone(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        }

        async fn stream_complete(
            &self,
            entry: &ModelEntry,
            messages: &[ChatMessage],
            opts: &CompletionOptions,
            _tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> sovereign_types::Result<CompletionResponse> {
            self.complete(entry, messages, opts).await
        }

        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            None
        }

        async fn unload(&self) -> sovereign_types::Result<()> {
            Ok(())
        }
    }

    let mut tmp = TempDirGuard::new("gui_endpoints");
    let data_dir = tmp.path().join("data");
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());

    let registry = ModelRegistry {
        reasoning: Some(ModelEntry {
            id: "test-reasoning-27b".into(),
            role: ModelRole::Reasoning,
            model_path: tmp.path().join("secret_models").join("reasoning.gguf"),
            size_bytes: Some(12_345_678),
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        code: Some(ModelEntry {
            id: "test-coder-7b".into(),
            role: ModelRole::Code,
            model_path: tmp.path().join("secret_models").join("coder.gguf"),
            size_bytes: Some(4_567_890),
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        vision: None,
        extra: Vec::new(),
    };
    let gpu = GpuCoordinator::new(registry, Arc::new(StaticModelBackend));

    let llm: Arc<dyn AgentLlm> = Arc::new(CoordinatorAgentLlm::new(Arc::clone(&gpu)));
    let services = build_app_services(&cfg, audit, Some(llm)).unwrap();
    services
        .kb
        .ingest_text(&KbDocInput {
            title: "Pump SOP".into(),
            source_path: "demo/pump_sop.md".into(),
            text: "Pump P-12 warning 4.5 mm/s critical 7.1 mm/s.".into(),
            page: None,
            requires_review: false,
        })
        .unwrap();
    services
        .kb
        .ingest_text(&KbDocInput {
            title: "Scan Plate".into(),
            source_path: "demo/scan.png".into(),
            text: "Handwritten seal log requires operator review.".into(),
            page: Some(1),
            requires_review: true,
        })
        .unwrap();

    let (_alloc_id, art_path) = services
        .artifacts
        .allocate_output_path("p12_notes", "txt")
        .unwrap();
    fs::write(&art_path, b"shift report body").unwrap();
    services
        .artifacts
        .register(
            Artifact {
                id: "art_text_demo01".into(),
                kind: ArtifactKind::Text,
                path: art_path.to_string_lossy().into_owned(),
                sha256: "abc123".into(),
                owner_user_id: None,
            },
            Some("art_text_demo01".into()),
        )
        .unwrap();

    let approval_rx = services
        .approvals
        .register_request(sovereign_types::ApprovalRequest {
            id: "apr_test_01".into(),
            tool: "write_file".into(),
            args: serde_json::json!({"path": "shift_note.md"}),
            risk: "medium".into(),
        })
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let mut state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    state.gpu = Some(Arc::clone(&gpu));
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    for path in [
        "/api/approvals",
        "/api/artifacts",
        "/api/models",
        "/api/kb/status",
    ] {
        let unauth = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(
            unauth.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "{path} must require auth"
        );
    }

    let kb_status: serde_json::Value = client
        .get(format!("{base}/api/kb/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(kb_status["doc_count"], 2);
    assert_eq!(kb_status["requires_review_count"], 1);
    assert!(kb_status["chunk_count"].as_u64().unwrap() >= 2);

    let arts_json: serde_json::Value = client
        .get(format!("{base}/api/artifacts"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(arts_json["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(arts_json["artifacts"][0]["id"], "art_text_demo01");

    let models_text = client
        .get(format!("{base}/api/models"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!models_text.contains("secret_models"));
    let models_json: serde_json::Value = serde_json::from_str(&models_text).unwrap();
    assert_eq!(models_json["models"].as_array().unwrap().len(), 2);
    assert_eq!(models_json["models"][0]["id"], "test-reasoning-27b");

    let pending_json: serde_json::Value = client
        .get(format!("{base}/api/approvals"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending_json["pending"].as_array().unwrap().len(), 1);
    assert_eq!(pending_json["pending"][0]["id"], "apr_test_01");

    let decision = client
        .post(format!("{base}/api/approvals/apr_test_01"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(decision.status(), reqwest::StatusCode::OK);
    assert!(approval_rx.await.unwrap());

    let after_json: serde_json::Value = client
        .get(format!("{base}/api/approvals"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_json["pending"].as_array().unwrap().len(), 0);

    handle.abort();
}

#[tokio::test]
async fn ring_approval_rejects_malformed_edits_without_resolving() {
    let mut tmp = TempDirGuard::new("invalid_ring_edits");
    let data_dir = tmp.path().join("data");
    let workspace = tmp.path().join("workspace");
    let bots = tmp.path().join("bots");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&bots).unwrap();
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\n[ring]\nenabled = true\n[ring.roots]\ndesktop = \"./roots/desktop\"\ndownloads = \"./roots/downloads\"\ndocuments = \"./roots/documents\"\n",
    )
    .unwrap();
    for root in ["desktop", "downloads", "documents"] {
        fs::create_dir_all(tmp.path().join("roots").join(root)).unwrap();
    }
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    let services = build_app_services(&cfg, audit, None).unwrap();
    services
        .approvals
        .register_request(ApprovalRequest {
            id: "apr_ring_bad_edits".to_owned(),
            tool: "email_send".to_owned(),
            args: serde_json::json!({ "ring": true }),
            risk: "high".to_owned(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    assert!(state.ring.is_some());
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/approvals/apr_ring_bad_edits"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "allow": true, "edits": { "subject": 42 } }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(state.approvals.pending_count(), 1);
    handle.abort();
    let _ = handle.await;
    drop(state);
}

#[cfg(unix)]
#[test]
fn token_file_guard_enforces_0600_and_resets_permissive_mode() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDirGuard::new("token_perms");
    let tok_path = tmp.path().join("nested").join("daemon.token");

    // 1. Fresh creation gets 0600
    let guard = TokenFileGuard::write_new(tok_path.clone(), "tok-fresh").unwrap();
    let mode = fs::metadata(&tok_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "expected fresh token mode 0600, got {mode:#o}");
    assert_eq!(fs::read_to_string(&tok_path).unwrap(), "tok-fresh\n");
    drop(guard);
    assert!(!tok_path.exists());

    // 2. Existing permissive file (0644) is reset to 0600 on overwrite
    fs::write(&tok_path, "old-token\n").unwrap();
    fs::set_permissions(&tok_path, fs::Permissions::from_mode(0o644)).unwrap();
    let guard2 = TokenFileGuard::write_new(tok_path.clone(), "tok-tightened").unwrap();
    let mode2 = fs::metadata(&tok_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode2, 0o600,
        "expected existing permissive token file reset to 0600, got {mode2:#o}"
    );
    assert_eq!(fs::read_to_string(&tok_path).unwrap(), "tok-tightened\n");
    drop(guard2);
}

#[tokio::test]
async fn kb_ingest_records_started_completed_failed_and_fails_closed_when_audit_fails() {
    let (tmp, base, token, state, handle) =
        spawn_test_daemon_custom("kb_ingest_audit", false, false, None, None).await;

    let good_file = tmp.path().join("workspace").join("good.txt");
    let empty_dir = tmp.path().join("workspace").join("empty_dir");
    let blocked_file = tmp.path().join("workspace").join("never_ingested.txt");
    fs::write(&good_file, "Pump P-12 vibration baseline is 2.1 mm/s.").unwrap();
    fs::create_dir_all(&empty_dir).unwrap();
    fs::write(
        &blocked_file,
        "UNIQUE_NEVER_INGESTED_AUDIT_FAIL_SENTINEL 999.",
    )
    .unwrap();

    let client = reqwest::Client::new();

    // 1. Successful ingest records `kb_ingest_started` then `kb_ingest` with matching ingest_id + path
    let ok_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": "good.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);

    // 2. Failed ingest (empty directory) records `kb_ingest_started` then `kb_ingest_failed`
    let fail_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": "empty_dir" }))
        .send()
        .await
        .unwrap();
    assert!(!fail_resp.status().is_success());

    let events = state.audit.events_since(0).unwrap();
    let ok_started = events
        .iter()
        .find(|e| e.event["kind"] == "kb_ingest_started" && e.event["path"] == "good.txt")
        .expect("missing kb_ingest_started for good.txt");
    let ok_done = events
        .iter()
        .find(|e| e.event["kind"] == "kb_ingest" && e.event["path"] == "good.txt")
        .expect("missing kb_ingest completion event for good.txt");
    assert_eq!(ok_started.event["ingest_id"], ok_done.event["ingest_id"]);
    assert!(ok_done.seq > ok_started.seq);

    let fail_started = events
        .iter()
        .find(|e| e.event["kind"] == "kb_ingest_started" && e.event["path"] == "empty_dir")
        .expect("missing kb_ingest_started for empty_dir");
    let fail_done = events
        .iter()
        .find(|e| {
            e.event["kind"] == "kb_ingest_failed"
                && e.event["ingest_id"] == fail_started.event["ingest_id"]
        })
        .expect("missing kb_ingest_failed matching ingest_id");
    assert!(fail_done.seq > fail_started.seq);

    // 3. Remove external HMAC key so audit append fails closed -> 500 and file is NOT ingested
    fs::remove_file(state.audit.key_path()).unwrap();
    let audit_err_resp = client
        .post(format!("{base}/api/kb/ingest"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "path": "never_ingested.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        audit_err_resp.status(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    );
    let err_hits = state
        .kb
        .search("UNIQUE_NEVER_INGESTED_AUDIT_FAIL_SENTINEL", 5)
        .unwrap();
    assert!(
        err_hits.is_empty(),
        "ingest must fail closed before indexing when pre-ingest audit fails"
    );

    handle.abort();
}

#[tokio::test]
async fn kb_search_respects_optional_scope_filter_via_http() {
    let (_tmp, base, token, state, handle) =
        spawn_test_daemon_custom("kb_scope_http", false, false, None, None).await;

    state
        .kb
        .ingest_scoped_text(
            &KbDocInput {
                title: "Plant A Log".to_owned(),
                source_path: "plant_a/log.md".to_owned(),
                text: "Pump P-12 vibration RMS 6.2 mm/s alpha_scope_marker".to_owned(),
                page: None,
                requires_review: false,
            },
            "plant_a",
            Some("2026-12-07T09:00:00Z"),
        )
        .unwrap();
    state
        .kb
        .ingest_scoped_text(
            &KbDocInput {
                title: "Plant B Log".to_owned(),
                source_path: "plant_b/log.md".to_owned(),
                text: "Pump P-12 vibration RMS 7.9 mm/s beta_scope_marker".to_owned(),
                page: None,
                requires_review: false,
            },
            "plant_b",
            Some("2026-12-07T09:00:00Z"),
        )
        .unwrap();

    let client = reqwest::Client::new();
    let resp_a = client
        .get(format!(
            "{base}/api/kb/search?q=vibration&scope=plant_a&limit=5"
        ))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_a.status(), reqwest::StatusCode::OK);
    let json_a: serde_json::Value = resp_a.json().await.unwrap();
    let hits_a = json_a["hits"].as_array().unwrap();
    assert_eq!(hits_a.len(), 1);
    assert!(hits_a[0]["text"]
        .as_str()
        .unwrap()
        .contains("alpha_scope_marker"));

    let resp_b = client
        .get(format!(
            "{base}/api/kb/search?q=vibration&scope=plant_b&limit=5"
        ))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_b.status(), reqwest::StatusCode::OK);
    let json_b: serde_json::Value = resp_b.json().await.unwrap();
    let hits_b = json_b["hits"].as_array().unwrap();
    assert_eq!(hits_b.len(), 1);
    assert!(hits_b[0]["text"]
        .as_str()
        .unwrap()
        .contains("beta_scope_marker"));

    handle.abort();
}

#[tokio::test]
async fn post_models_load_switches_to_extra_thinking_model() {
    let mock_weights = std::env::current_exe().unwrap();
    let registry = ModelRegistry {
        code: Some(ModelEntry {
            id: "qwen2.5-coder-7b".to_owned(),
            role: ModelRole::Code,
            model_path: mock_weights.clone(),
            size_bytes: None,
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        reasoning: None,
        vision: None,
        extra: vec![ModelEntry {
            id: "gemma4:e2b".to_owned(),
            role: ModelRole::Reasoning,
            model_path: mock_weights,
            size_bytes: Some(3_502_493_472),
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: true,
        }],
    };
    let gpu = GpuCoordinator::new(registry, Arc::new(MockStatusBackend::default()));
    let (_tmp, base, token, handle) =
        spawn_test_daemon_with_gpu("models_load", false, false, Some(Arc::clone(&gpu))).await;
    let client = reqwest::Client::new();

    let listed: serde_json::Value = client
        .get(format!("{base}/api/models"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let models = listed["models"].as_array().unwrap();
    let gemma = models.iter().find(|m| m["id"] == "gemma4:e2b").unwrap();
    assert_eq!(gemma["supports_thinking"], true);

    let load_resp = client
        .post(format!("{base}/api/models/load"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "model_id": "gemma4:e2b" }))
        .send()
        .await
        .unwrap();
    assert_eq!(load_resp.status(), reqwest::StatusCode::OK);
    let load_json: serde_json::Value = load_resp.json().await.unwrap();
    assert_eq!(load_json["ok"], true);
    assert_eq!(load_json["model_resident"], "gemma4:e2b");
    assert_eq!(load_json["model"]["supports_thinking"], true);

    let bad_resp = client
        .post(format!("{base}/api/models/load"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "model_id": "nonexistent-model" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), reqwest::StatusCode::NOT_FOUND);

    gpu.shutdown().await;
    handle.abort();
}

#[tokio::test]
async fn cw11_agent_routes_allow_non_admin_with_caller_acl() {
    // CW-11 replaces the temporary CW-04 admin-only gate with per-caller ACL:
    // non-admin callers reach chat/ring/approvals; isolation is enforced per caller.
    let (_tmp, base, token, state, handle) =
        spawn_test_daemon_custom("cw11_agent_acl", false, false, None, None).await;

    // Non-admin ring_users caller with a known token.
    let user_token = "cw11-ring-user-token";
    state
        .users
        .add_user(
            &NewUser::new(
                "usr_ring",
                "Ring User",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                user_token,
            )
            .unwrap(),
        )
        .unwrap();
    let client = reqwest::Client::new();
    let chat_body = serde_json::json!({ "message": "read CANARY-A7" });
    let runs_body = serde_json::json!({ "prompt": "read CANARY-A7" });

    // 1. ring_users token -> POST /api/chat -> 200 (gate removed; no LLM here).
    let chat_user = client
        .post(format!("{base}/api/chat"))
        .header(AUTHORIZATION, format!("Bearer {user_token}"))
        .json(&chat_body)
        .send()
        .await
        .unwrap();
    assert_eq!(chat_user.status(), reqwest::StatusCode::OK);
    let user_text = chat_user.text().await.unwrap();
    assert!(user_text.contains("unavailable"));

    // 2. ring_users token -> POST /api/ring/runs -> same as admin (404 ring_disabled).
    let runs_user = client
        .post(format!("{base}/api/ring/runs"))
        .header(AUTHORIZATION, format!("Bearer {user_token}"))
        .json(&runs_body)
        .send()
        .await
        .unwrap();
    assert_eq!(runs_user.status(), reqwest::StatusCode::NOT_FOUND);

    // 3. Daemon token unchanged: chat streams 200, ring 404, never 403.
    let chat_ok = client
        .post(format!("{base}/api/chat"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&chat_body)
        .send()
        .await
        .unwrap();
    assert_eq!(chat_ok.status(), reqwest::StatusCode::OK);
    let chat_text = chat_ok.text().await.unwrap();
    assert!(chat_text.contains("unavailable"));

    let runs_through = client
        .post(format!("{base}/api/ring/runs"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&runs_body)
        .send()
        .await
        .unwrap();
    assert_eq!(runs_through.status(), reqwest::StatusCode::NOT_FOUND);

    // 4. Approvals are per-caller: non-admin reads own (200, empty) and gets
    // 404 (not 403) for unknown ids; cross-user 403 is covered by CW-11 ACL tests.
    let approvals_user = client
        .get(format!("{base}/api/approvals"))
        .header(AUTHORIZATION, format!("Bearer {user_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(approvals_user.status(), reqwest::StatusCode::OK);
    let user_pending: serde_json::Value = approvals_user.json().await.unwrap();
    assert_eq!(user_pending["pending"].as_array().unwrap().len(), 0);

    let decide_missing_user = client
        .post(format!("{base}/api/approvals/apr_missing"))
        .header(AUTHORIZATION, format!("Bearer {user_token}"))
        .json(&serde_json::json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(decide_missing_user.status(), reqwest::StatusCode::NOT_FOUND);

    // 5. Daemon token still reads approvals (200) and gets 404 for unknown ids.
    let approvals_ok = client
        .get(format!("{base}/api/approvals"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(approvals_ok.status(), reqwest::StatusCode::OK);

    let decide_missing = client
        .post(format!("{base}/api/approvals/apr_missing"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(decide_missing.status(), reqwest::StatusCode::NOT_FOUND);

    // 6. H2: /api/audit and /api/audit/verify require workstation admin.
    for path in ["/api/audit", "/api/audit/verify"] {
        let non_admin = client
            .get(format!("{base}{path}"))
            .header(AUTHORIZATION, format!("Bearer {user_token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(non_admin.status(), reqwest::StatusCode::FORBIDDEN);

        let admin_ok = client
            .get(format!("{base}{path}"))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(admin_ok.status(), reqwest::StatusCode::OK);
    }

    // 7. H1: Artifacts enforce owner_user_id (non-admin sees own only; outsider gets 404).
    let tok_alice = "tok_alice_art_h1";
    let tok_bob = "tok_bob_art_h1";
    state
        .users
        .add_user(
            &NewUser::new(
                "usr_alice_h1",
                "Alice",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                tok_alice,
            )
            .unwrap(),
        )
        .unwrap();
    state
        .users
        .add_user(
            &NewUser::new(
                "usr_bob_h1",
                "Bob",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                tok_bob,
            )
            .unwrap(),
        )
        .unwrap();
    let (_alloc_alice, alice_path) = state
        .artifacts
        .allocate_output_path("alice_report", "txt")
        .unwrap();
    fs::write(&alice_path, b"alice confidential body").unwrap();
    let alice_art = state
        .artifacts
        .register_for_owner(
            Artifact {
                id: "art_text_alice1".into(),
                kind: ArtifactKind::Text,
                path: alice_path.to_string_lossy().into_owned(),
                sha256: "alice123".into(),
                owner_user_id: None,
            },
            Some("art_text_alice1".into()),
            Some("usr_alice_h1"),
        )
        .unwrap();

    let bob_list: serde_json::Value = client
        .get(format!("{base}/api/artifacts"))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_list["artifacts"].as_array().unwrap().len(), 0);
    let bob_get = client
        .get(format!("{base}/api/artifacts/{}", alice_art.id))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_get.status(), reqwest::StatusCode::NOT_FOUND);

    let alice_list: serde_json::Value = client
        .get(format!("{base}/api/artifacts"))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(alice_list["artifacts"].as_array().unwrap().len(), 1);
    let alice_get = client
        .get(format!("{base}/api/artifacts/{}", alice_art.id))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(alice_get.status(), reqwest::StatusCode::OK);

    // 8. M1: POST /api/models/load requires admin role.
    let user_load = client
        .post(format!("{base}/api/models/load"))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .json(&serde_json::json!({ "model_id": "reasoning" }))
        .send()
        .await
        .unwrap();
    assert_eq!(user_load.status(), reqwest::StatusCode::FORBIDDEN);
    let admin_load = client
        .post(format!("{base}/api/models/load"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({ "model_id": "reasoning" }))
        .send()
        .await
        .unwrap();
    assert_eq!(admin_load.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);

    drop(state);
    handle.abort();
}

#[tokio::test]
async fn extra_only_model_config_initializes_gpu_coordinator() {
    let tmp = TempDirGuard::new("extra_only_model");
    fs::create_dir_all(tmp.path().join("workspace")).unwrap();
    fs::write(tmp.path().join("llama-server.exe"), b"placeholder binary").unwrap();
    let config_path = tmp.path().join("sovereign.toml");
    fs::write(
        &config_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[runtime]\nllama_server_bin = \"./llama-server.exe\"\n\n[[models.extra]]\nid = \"gemma4:e2b\"\nrole = \"reasoning\"\nmodel_path = \"./gemma4.gguf\"\nsupports_thinking = true\n",
    )
    .unwrap();
    let cfg = SovereignConfig::load(Some(&config_path), None).unwrap();
    let llm_config = sovereign_llm::LlmRuntimeConfig::from_toml_file(
        cfg.config_path.as_deref().unwrap(),
        Some(&cfg.data_dir),
    )
    .unwrap();
    assert!(llm_config.llama_server_bin.as_ref().unwrap().is_file());
    assert_eq!(llm_config.registry.extra.len(), 1);

    let services = build_gpu_coordinator(&cfg)
        .expect("extra-only registry should initialize the GPU coordinator");
    let models = services.coordinator.configured_models();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gemma4:e2b");
    assert!(models[0].supports_thinking);
}

#[tokio::test]
async fn daemon_rejects_non_loopback_mail_and_omits_warning_from_status() {
    let tmp = TempDirGuard::new("mail_reject_non_loopback");
    let cfg_path = tmp.path().join("sovereign.toml");

    // 1. Non-loopback smtp_host without a matching private CIDR in allowed_host_cidrs fails closed.
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"10.0.0.5\"\nsmtp_tls = \"starttls\"\nreader = \"none\"\n",
    )
    .unwrap();
    let err = SovereignConfig::load(Some(&cfg_path), None).unwrap_err();
    assert!(err.to_string().contains("loopback"), "err={err}");

    // 2. Overly broad /8 CIDR in allowed_host_cidrs is rejected (< /16 minimum).
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"10.0.0.5\"\nsmtp_tls = \"starttls\"\nallowed_host_cidrs = [\"127.0.0.0/8\", \"10.0.0.0/8\"]\nreader = \"none\"\n",
    )
    .unwrap();
    let err = SovereignConfig::load(Some(&cfg_path), None).unwrap_err();
    assert!(err.to_string().contains("/16 minimum"), "err={err}");

    // 3. Non-loopback smtp_host inside allowed_host_cidrs with smtp_tls = "none" fails TLS policy.
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"10.0.0.5\"\nsmtp_tls = \"none\"\nallowed_host_cidrs = [\"10.0.0.0/24\"]\nreader = \"none\"\n",
    )
    .unwrap();
    let err = SovereignConfig::load(Some(&cfg_path), None).unwrap_err();
    assert!(err.to_string().contains("smtp_tls"), "err={err}");

    // 4. Non-loopback RFC1918 /24 inside allowed_host_cidrs with starttls loads cleanly.
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"10.0.0.5\"\nsmtp_tls = \"starttls\"\nallowed_host_cidrs = [\"10.0.0.0/24\"]\nreader = \"none\"\n",
    )
    .unwrap();
    let lan_cfg = SovereignConfig::load(Some(&cfg_path), None).unwrap();
    assert_eq!(lan_cfg.ring.mail.smtp_host, "10.0.0.5");

    let (_tmp, base, token, handle) = spawn_test_daemon("mail_loopback_default", false, false).await;
    let client = reqwest::Client::new();
    let status: serde_json::Value = client
        .get(format!("{base}/api/status"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(status.get("mail_non_loopback_warning").is_none());
    handle.abort();
}
