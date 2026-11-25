use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, HOST, ORIGIN};
use sovereign::audit::AuditStore;
use sovereign::bots::load_bots;
use sovereign::config::SovereignConfig;
use sovereign::server::{
    build_app_state, build_router, format_ingest_summary, generate_session_token,
    is_allowed_origin, is_loopback_host, AppServices, TokenFileGuard,
};
use sovereign::services::{build_ingest_pipeline, open_kb_store};
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, JobPriority, LlmBackend, ModelEntry,
    ModelRegistry, ResidentModelInfo, StreamChunk,
};
use sovereign_types::{ChatMessage, ChatRole, ModelRole};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_c4_test_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn spawn_test_daemon(
    label: &str,
    with_bots: bool,
    with_gui: bool,
) -> (TempDirGuard, String, String, tokio::task::JoinHandle<()>) {
    spawn_test_daemon_with_gpu(label, with_bots, with_gui, None).await
}

async fn spawn_test_daemon_with_gpu(
    label: &str,
    with_bots: bool,
    with_gui: bool,
    gpu: Option<Arc<GpuCoordinator>>,
) -> (TempDirGuard, String, String, tokio::task::JoinHandle<()>) {
    let tmp = TempDirGuard::new(label);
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
tools = ["kb_search", "read_file"]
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
    let kb = open_kb_store(&cfg).unwrap();
    let pipeline = Arc::new(build_ingest_pipeline(&cfg));
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    audit
        .append(serde_json::json!({ "kind": "test_boot" }))
        .unwrap();
    let bots = load_bots(&cfg.bots_dir).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(
        cfg,
        token.clone(),
        false,
        addr.port(),
        AppServices {
            kb,
            pipeline,
            audit,
            bots,
            gpu,
        },
    );
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (tmp, format!("http://{addr}"), token, handle)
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
fn audit_store_detects_tamper_truncation_and_preserves_monotonic_seq() {
    let tmp = TempDirGuard::new("audit with spaces");
    {
        let audit = AuditStore::open(tmp.path()).unwrap();
        let e0 = audit
            .append(serde_json::json!({"kind": "boot", "api_key": "sk-secret999999"}))
            .unwrap();
        let e1 = audit.append(serde_json::json!({"kind": "ingest"})).unwrap();
        assert_eq!(e0.seq, 0);
        assert_eq!(e0.event["api_key"], sovereign_safety::REDACTED_MARKER);
        assert!(!e0.event.to_string().contains("sk-secret999999"));
        assert_eq!(e1.seq, 1);
        assert!(audit.verify().ok);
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

    // /api/kb/ingest + /api/kb/search (including space path and failed_files field)
    let corpus = tmp.path().join("space corpus");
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
        }),
        reasoning: None,
        vision: None,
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
