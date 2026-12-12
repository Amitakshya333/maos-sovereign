use async_trait::async_trait;
use reqwest::header::AUTHORIZATION;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::build_app_services;
use sovereign_kb::vault::NewUser;
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, LlmBackend, ModelEntry, ModelRegistry,
    ResidentModelInfo, StreamChunk,
};
use sovereign_types::{ChatMessage, ModelRole, Result, SovereignError, ToolCall};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_code_api_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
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

struct FakeCodeLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
    slow_first_notify: Option<Arc<Notify>>,
}

impl FakeCodeLlm {
    fn with_responses(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            slow_first_notify: None,
        }
    }

    fn blocking(notify: Arc<Notify>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            slow_first_notify: Some(notify),
        }
    }
}

#[async_trait]
impl LlmBackend for FakeCodeLlm {
    async fn ensure_loaded(&self, _model: &ModelEntry) -> Result<()> {
        Ok(())
    }

    async fn complete(
        &self,
        _model: &ModelEntry,
        _messages: &[ChatMessage],
        _opts: &CompletionOptions,
    ) -> Result<CompletionResponse> {
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("no scripted response".into()))
    }

    async fn stream_complete(
        &self,
        _model: &ModelEntry,
        _messages: &[ChatMessage],
        _opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        if let Some(ref n) = self.slow_first_notify {
            n.notify_waiters();
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
        let resp = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("no scripted response".into()))?;
        if let Some(tx) = tx {
            if !resp.content.is_empty() {
                let _ = tx.send(StreamChunk::Token(resp.content.clone()));
            }
            let _ = tx.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> Result<()> {
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        None
    }
}

struct TestServer {
    base_url: String,
    token: String,
    state: AppState,
    _tmp: TempDirGuard,
}

async fn spawn_test_server(
    label: &str,
    code_enabled: bool,
    backend: Option<Arc<dyn LlmBackend>>,
) -> TestServer {
    let tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("data");
    let ws = tmp.path().join("workspace");
    let repo = ws.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(tmp.path().join("bots")).unwrap();
    fs::create_dir_all(tmp.path().join("templates")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a - b\n}\n",
    )
    .unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        format!(
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\ntemplates_dir = \"./templates\"\n\n[code]\nenabled = {code_enabled}\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n"
        ),
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&data_dir).unwrap());
    let mut services = build_app_services(&cfg, audit, None).unwrap();

    if let Some(b) = backend {
        let registry = ModelRegistry {
            code: Some(ModelEntry {
                id: "fake-code".into(),
                role: ModelRole::Code,
                model_path: PathBuf::from("fake-code.gguf"),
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
        let gpu = GpuCoordinator::new(registry, b);
        services.agent_llm = Some(Arc::new(sovereign_agent::CoordinatorAgentLlm::new(
            Arc::clone(&gpu),
        )));
        services.gpu = Some(gpu);
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, port, services);
    let app = build_router(state.clone());

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    TestServer {
        base_url: format!("http://127.0.0.1:{port}"),
        token,
        state,
        _tmp: tmp,
    }
}

#[derive(Debug)]
struct ParsedSse {
    id: Option<u64>,
    event: String,
    data: Value,
}

fn parse_sse_frames(raw: &str) -> Vec<ParsedSse> {
    let normalized = raw.replace("\r\n", "\n");
    let mut out = Vec::new();
    for block in normalized.split("\n\n") {
        let mut id = None;
        let mut event = None;
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("id:") {
                id = rest.trim().parse::<u64>().ok();
            } else if let Some(rest) = line.strip_prefix("event:") {
                event = Some(rest.trim().to_owned());
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim());
            }
        }
        if let Some(ev) = event {
            if data_lines.is_empty() {
                continue;
            }
            let joined = data_lines.join("\n");
            if let Ok(val) = serde_json::from_str::<Value>(&joined) {
                out.push(ParsedSse {
                    id,
                    event: ev,
                    data: val,
                });
            }
        }
    }
    out
}

#[tokio::test]
async fn code_api_requires_admin_and_respects_disabled_flag() {
    let srv = spawn_test_server("auth_disabled", false, None).await;
    let client = reqwest::Client::new();

    // Unauthenticated -> 401
    let unauth = client
        .get(format!("{}/api/code/config", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    // Non-admin user -> 403 on every /api/code/* route
    let non_admin_token = "user-non-admin-tok";
    srv.state
        .users
        .add_user(
            &NewUser::new(
                "usr_reader",
                "Reader",
                vec!["ops".into()],
                vec!["internal".into()],
                non_admin_token,
            )
            .unwrap(),
        )
        .unwrap();

    for (method, path) in [
        ("GET", "/api/code/config"),
        ("GET", "/api/code/sessions"),
        ("POST", "/api/code/sessions"),
        ("GET", "/api/code/sessions/s1/files"),
        ("POST", "/api/code/sessions/s1/messages"),
        ("GET", "/api/code/sessions/s1/events"),
        ("POST", "/api/code/sessions/s1/cancel"),
    ] {
        let req = match method {
            "GET" => client.get(format!("{}{}", srv.base_url, path)),
            _ => client.post(format!("{}{}", srv.base_url, path)).json(&json!({})),
        };
        let resp = req
            .header(AUTHORIZATION, format!("Bearer {non_admin_token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "expected 403 for {method} {path}");
    }

    // Admin GET /api/code/config works even when disabled
    let cfg_resp = client
        .get(format!("{}/api/code/config", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), 200);
    let cfg_json: Value = cfg_resp.json().await.unwrap();
    assert_eq!(cfg_json["enabled"], false);
    assert_eq!(cfg_json["context_window"], 16384);

    // Admin POST /api/code/sessions when disabled -> 404
    let sess_resp = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(sess_resp.status(), 404);
}

#[tokio::test]
async fn code_api_streams_edit_and_run_with_approval_and_replay() {
    let backend = Arc::new(FakeCodeLlm::with_responses(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_read".into(),
                name: "code_read".into(),
                arguments: json!({ "path": "src/lib.rs" }),
            }],
            model: "fake-code".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_edit".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "start_line": 2,
                    "end_line": 2,
                    "new_text": "    a + b"
                }),
            }],
            model: "fake-code".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Patched add(a, b).".into(),
            tool_calls: Vec::new(),
            model: "fake-code".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]));
    let srv = spawn_test_server("stream_edit", true, Some(backend)).await;
    let client = reqwest::Client::new();

    // Confined path check: escaping workspace_root is forbidden (accepts both `workspace` and `repo_root`).
    let bad_sess = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": "../outside" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_sess.status(), 403);

    // Create session.
    let sess_resp = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(sess_resp.status(), 200);
    let sess_json: Value = sess_resp.json().await.unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap().to_owned();
    let repo_str = sess_json["repo_root"].as_str().unwrap();
    assert!(!repo_str.starts_with(r"\\?\"), "unexpected verbatim prefix: {repo_str}");

    // Auto-approve the pending code.edit approval via POST /api/approvals/{id}.
    let approvals_client = client.clone();
    let base_url = srv.base_url.clone();
    let token = srv.token.clone();
    let approver = tokio::spawn(async move {
        for _ in 0..80 {
            let list_resp: Value = approvals_client
                .get(format!("{base_url}/api/approvals"))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if let Some(arr) = list_resp["pending"].as_array() {
                if let Some(item) = arr.first() {
                    let id = item["id"].as_str().unwrap();
                    let dec = approvals_client
                        .post(format!("{base_url}/api/approvals/{id}"))
                        .header(AUTHORIZATION, format!("Bearer {token}"))
                        .json(&json!({ "allow": true }))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(dec.status(), 200);
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("approval never appeared");
    });

    let sse_resp = client
        .post(format!(
            "{}/api/code/sessions/{session_id}/messages",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "prompt": "Fix add(a, b)" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), 200);
    let raw_sse = sse_resp.text().await.unwrap();
    approver.await.unwrap();

    let events = parse_sse_frames(&raw_sse);
    let names: Vec<&str> = events.iter().map(|e| e.event.as_str()).collect();
    let user_message_idx = names
        .iter()
        .position(|name| *name == "code.user.message")
        .expect("turn stream should include the user prompt");
    let turn_started_idx = names
        .iter()
        .position(|name| *name == "code.turn.started")
        .unwrap();
    assert!(user_message_idx < turn_started_idx);
    assert_eq!(events[user_message_idx].data["role"], json!("user"));
    assert_eq!(
        events[user_message_idx].data["text"],
        json!("Fix add(a, b)")
    );
    assert_eq!(
        events[user_message_idx].data["turn_id"],
        events[turn_started_idx].data["turn_id"]
    );
    assert!(names.contains(&"code.turn.started"));
    assert!(names.contains(&"code.tool.call"));
    assert!(names.contains(&"code.tool.result"));
    assert!(names.contains(&"code.approval.required"));
    assert!(names.contains(&"code.approval.resolved"));
    assert!(names.contains(&"code.edit.applied"));
    assert!(names.contains(&"code.message.delta"));
    assert!(names.contains(&"code.turn.completed"));

    for (idx, ev) in events.iter().enumerate() {
        assert_eq!(ev.id, Some((idx + 1) as u64));
        assert_eq!(ev.data["seq"], json!((idx + 1) as u64));
        assert_eq!(ev.data["session_id"], json!(session_id));
    }

    // A cold replay from the beginning includes the user prompt before turn events.
    let mut replay_resp = client
        .get(format!(
            "{}/api/code/sessions/{session_id}/events?after_seq=0",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), 200);
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(150), replay_resp.chunk()).await
        {
            Ok(Ok(Some(bytes))) => {
                buf.push_str(&String::from_utf8_lossy(&bytes));
                if buf.contains("code.turn.completed") {
                    break;
                }
            }
            _ => break,
        }
    }
    let replayed = parse_sse_frames(&buf);
    assert!(!replayed.is_empty());
    assert_eq!(replayed[0].event, "code.user.message");
    assert_eq!(replayed[0].data["text"], json!("Fix add(a, b)"));
    assert!(replayed.iter().any(|e| e.event == "code.turn.started"));
}

#[tokio::test]
async fn code_api_conflicts_on_concurrent_turn_and_supports_cancel() {
    let started = Arc::new(Notify::new());
    let backend = Arc::new(FakeCodeLlm::blocking(Arc::clone(&started)));
    let srv = spawn_test_server("conflict_cancel", true, Some(backend)).await;
    let client = reqwest::Client::new();

    let sess_json: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap().to_owned();
    let repo_str = sess_json["repo_root"].as_str().unwrap();
    assert!(!repo_str.starts_with(r"\\?\"), "unexpected verbatim prefix: {repo_str}");

    let client_turn1 = client.clone();
    let url_turn1 = format!("{}/api/code/sessions/{session_id}/messages", srv.base_url);
    let tok1 = srv.token.clone();
    let turn1 = tokio::spawn(async move {
        let resp = client_turn1
            .post(url_turn1)
            .header(AUTHORIZATION, format!("Bearer {tok1}"))
            .json(&json!({ "message": "Wait forever" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        resp.text().await.unwrap()
    });

    started.notified().await;

    // Second concurrent turn must return 409 Conflict.
    let conflict = client
        .post(format!(
            "{}/api/code/sessions/{session_id}/messages",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "message": "Second turn" }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), 409);

    // Cancel active turn.
    let cancel_resp = client
        .post(format!(
            "{}/api/code/sessions/{session_id}/cancel",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_resp.status(), 200);
    let cancel_json: Value = cancel_resp.json().await.unwrap();
    assert_eq!(cancel_json["cancelled"], true);

    let sse_text = turn1.await.unwrap();
    let events = parse_sse_frames(&sse_text);
    assert!(events.iter().any(|e| {
        e.event == "code.turn.completed" && e.data["status"] == json!("cancelled")
    }));
}

#[tokio::test]
async fn chat_session_id_persists_multi_turn_history_and_enforces_acl() {
    struct RecordingChatBackend {
        seen_prompts: Mutex<Vec<Vec<ChatMessage>>>,
    }
    #[async_trait]
    impl LlmBackend for RecordingChatBackend {
        async fn ensure_loaded(&self, _model: &ModelEntry) -> Result<()> {
            Ok(())
        }
        async fn complete(
            &self,
            _model: &ModelEntry,
            _messages: &[ChatMessage],
            _opts: &CompletionOptions,
        ) -> Result<CompletionResponse> {
            unreachable!()
        }
        async fn stream_complete(
            &self,
            _model: &ModelEntry,
            messages: &[ChatMessage],
            _opts: &CompletionOptions,
            tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> Result<CompletionResponse> {
            self.seen_prompts.lock().unwrap().push(messages.to_vec());
            let reply = if messages.iter().any(|m| m.content.contains("alpha.txt")) {
                "Your file is alpha.txt.".to_owned()
            } else {
                "Noted.".to_owned()
            };
            let resp = CompletionResponse {
                content: reply.clone(),
                tool_calls: Vec::new(),
                model: "fake-code".to_owned(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            };
            if let Some(tx) = tx {
                let _ = tx.send(StreamChunk::Token(reply));
                let _ = tx.send(StreamChunk::Done(resp.clone()));
            }
            Ok(resp)
        }
        async fn unload(&self) -> Result<()> {
            Ok(())
        }
        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            None
        }
    }

    let backend = Arc::new(RecordingChatBackend {
        seen_prompts: Mutex::new(Vec::new()),
    });
    let srv = spawn_test_server("chat_history", false, Some(Arc::clone(&backend) as Arc<dyn LlmBackend>)).await;
    let client = reqwest::Client::new();

    // Non-admin user 1 starts session_id "chat_s1".
    let u1_tok = "tok-user-1";
    let u2_tok = "tok-user-2";
    srv.state
        .users
        .add_user(&NewUser::new("usr_1", "User 1", vec!["ops".into()], vec![], u1_tok).unwrap())
        .unwrap();
    srv.state
        .users
        .add_user(&NewUser::new("usr_2", "User 2", vec!["ops".into()], vec![], u2_tok).unwrap())
        .unwrap();

    let t1 = client
        .post(format!("{}/api/chat", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {u1_tok}"))
        .json(&json!({
            "bot": "lead",
            "session_id": "chat_s1",
            "message": "Remember file alpha.txt"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(t1.status(), 200);
    let _ = t1.text().await.unwrap();

    // Second turn with the same session_id carries turn 1 context.
    let t2 = client
        .post(format!("{}/api/chat", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {u1_tok}"))
        .json(&json!({
            "bot": "lead",
            "session_id": "chat_s1",
            "message": "What file did I mention?"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(t2.status(), 200);
    let body2 = t2.text().await.unwrap();
    assert!(body2.contains("Your file is alpha.txt."), "got: {body2}");

    {
        let seen = backend.seen_prompts.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].iter().any(|m| m.content.contains("Remember file alpha.txt")));
        assert!(seen[1].iter().any(|m| m.content.contains("Your file is alpha.txt.")));
    }

    // Another non-admin caller gets 403 Forbidden on the same session_id.
    let cross = client
        .post(format!("{}/api/chat", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {u2_tok}"))
        .json(&json!({
            "bot": "lead",
            "session_id": "chat_s1",
            "message": "Steal context"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), 403);
}

#[tokio::test]
async fn cm05_code_message_routes_model_id_thinking_and_rejects_unknown_or_missing() {
    struct ModelCaptureBackend {
        calls: Mutex<Vec<(String, Option<bool>)>>,
    }
    #[async_trait]
    impl LlmBackend for ModelCaptureBackend {
        async fn ensure_loaded(&self, _model: &ModelEntry) -> Result<()> {
            Ok(())
        }
        async fn complete(
            &self,
            _model: &ModelEntry,
            _messages: &[ChatMessage],
            _opts: &CompletionOptions,
        ) -> Result<CompletionResponse> {
            unreachable!()
        }
        async fn stream_complete(
            &self,
            model: &ModelEntry,
            _messages: &[ChatMessage],
            opts: &CompletionOptions,
            tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> Result<CompletionResponse> {
            self.calls
                .lock()
                .unwrap()
                .push((model.id.clone(), opts.enable_thinking));
            if model.id == "missing-on-disk" {
                return Err(SovereignError::Unavailable(
                    "required asset missing or unreadable".into(),
                ));
            }
            let resp = CompletionResponse {
                content: "Done.".to_owned(),
                tool_calls: Vec::new(),
                model: model.id.clone(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            };
            if let Some(tx) = tx {
                let _ = tx.send(StreamChunk::Token("Done.".to_owned()));
                let _ = tx.send(StreamChunk::Done(resp.clone()));
            }
            Ok(resp)
        }
        async fn unload(&self) -> Result<()> {
            Ok(())
        }
        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            None
        }
    }

    let tmp = TempDirGuard::new("cm05_model_thinking");
    let data_dir = tmp.path().join("data");
    let ws = tmp.path().join("workspace");
    let repo = ws.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(tmp.path().join("bots")).unwrap();
    fs::create_dir_all(tmp.path().join("templates")).unwrap();
    fs::write(repo.join("src/lib.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\ntemplates_dir = \"./templates\"\n\n[code]\nenabled = true\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&data_dir).unwrap());
    let mut services = build_app_services(&cfg, audit, None).unwrap();

    let backend = Arc::new(ModelCaptureBackend {
        calls: Mutex::new(Vec::new()),
    });
    let registry = ModelRegistry {
        code: Some(ModelEntry {
            id: "fake-code".into(),
            role: ModelRole::Code,
            model_path: PathBuf::from("fake-code.gguf"),
            size_bytes: None,
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        reasoning: None,
        vision: None,
        extra: vec![
            ModelEntry {
                id: "alt-code".into(),
                role: ModelRole::Code,
                model_path: PathBuf::from("alt-code.gguf"),
                size_bytes: None,
                sha256: None,
                mmproj_path: None,
                mmproj_size_bytes: None,
                mmproj_sha256: None,
                supports_thinking: true,
            },
            ModelEntry {
                id: "missing-on-disk".into(),
                role: ModelRole::Code,
                model_path: tmp.path().join("does-not-exist.gguf"),
                size_bytes: None,
                sha256: None,
                mmproj_path: None,
                mmproj_size_bytes: None,
                mmproj_sha256: None,
                supports_thinking: false,
            },
        ],
    };
    let gpu = GpuCoordinator::new(registry, Arc::clone(&backend) as Arc<dyn LlmBackend>);
    services.agent_llm = Some(Arc::new(sovereign_agent::CoordinatorAgentLlm::new(
        Arc::clone(&gpu),
    )));
    services.gpu = Some(gpu);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, port, services);
    let app = build_router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base_url = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();

    let sess_json: Value = client
        .post(format!("{base_url}/api/code/sessions"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess_json["session_id"].as_str().unwrap();

    // 1. Explicit model_id + enable_thinking=true pass cleanly to GpuCoordinator.
    let ok_resp = client
        .post(format!("{base_url}/api/code/sessions/{sid}/messages"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&json!({
            "prompt": "Say done",
            "model_id": "alt-code",
            "enable_thinking": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), 200);
    let _ = ok_resp.text().await.unwrap();
    {
        let calls = backend.calls.lock().unwrap();
        assert_eq!(calls.as_slice(), &[("alt-code".to_owned(), Some(true))]);
    }

    // 2. Unknown model_id must fail without calling backend (no silent fallback).
    let unknown_resp = client
        .post(format!("{base_url}/api/code/sessions/{sid}/messages"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&json!({
            "prompt": "Say done",
            "model_id": "no-such-model",
            "enable_thinking": false,
        }))
        .send()
        .await
        .unwrap();
    assert!(
        unknown_resp.status().is_client_error(),
        "expected 4xx on unknown model_id, got {}",
        unknown_resp.status()
    );
    assert_eq!(backend.calls.lock().unwrap().len(), 1);

    // 3. Configured model failing load / missing on disk emits error, never falls back to default.
    let miss_resp = client
        .post(format!("{base_url}/api/code/sessions/{sid}/messages"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&json!({
            "prompt": "Say done",
            "model_id": "missing-on-disk",
        }))
        .send()
        .await
        .unwrap();
    let miss_status = miss_resp.status();
    let miss_body = miss_resp.text().await.unwrap();
    assert!(
        !miss_status.is_success()
            || (miss_body.contains("code.error") && !miss_body.contains("fake-code")),
        "missing model should fail cleanly without fallback: status={miss_status}, body={miss_body}"
    );
    assert!(
        !backend.calls.lock().unwrap().iter().any(|(id, _)| id == "fake-code"),
        "missing-on-disk must never silently fall back to fake-code"
    );
}

#[tokio::test]
async fn cm03_cm01_code_sessions_list_and_confined_files_endpoints() {
    let srv = spawn_test_server(
        "cm03_cm01",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();

    // Seed skipped/sensitive directories inside repo to verify confinement & exclusions.
    let repo = srv._tmp.path().join("workspace/repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".git/config"), "[core]\n").unwrap();
    fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    fs::write(repo.join("node_modules/pkg/index.js"), "module.exports={};").unwrap();
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::write(repo.join("target/debug/bin"), "bin").unwrap();

    // Create two sessions for two separate admin callers.
    let admin2_tok = "tok-admin-2";
    srv.state
        .users
        .add_user(
            &NewUser::new(
                "usr_admin2",
                "Admin 2",
                vec!["admin".into()],
                vec!["internal".into()],
                admin2_tok,
            )
            .unwrap(),
        )
        .unwrap();

    let s1_json: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let s1 = s1_json["session_id"].as_str().unwrap().to_owned();

    let s2_json: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {admin2_tok}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let s2 = s2_json["session_id"].as_str().unwrap().to_owned();

    // GET /api/code/sessions is caller-scoped.
    let list1 = client
        .get(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(list1.status(), 200);
    let list1_json: Value = list1.json().await.unwrap();
    let sessions1 = list1_json["sessions"].as_array().unwrap();
    assert!(sessions1.iter().any(|s| s["session_id"] == json!(s1)));
    assert!(!sessions1.iter().any(|s| s["session_id"] == json!(s2)));
    let row = sessions1.iter().find(|s| s["session_id"] == json!(s1)).unwrap();
    assert!(row["repo_root"].as_str().is_some_and(|r| !r.is_empty()));
    assert!(row["created_at"].as_str().is_some_and(|c| !c.is_empty()));

    // GET /api/code/sessions/{id}/files returns confined entries/files without .git/target/node_modules.
    let files_resp = client
        .get(format!("{}/api/code/sessions/{s1}/files", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(files_resp.status(), 200);
    let files_json: Value = files_resp.json().await.unwrap();
    let files = files_json["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f == "src/lib.rs"));
    assert!(!files.iter().any(|f| f.as_str().unwrap().contains(".git")));
    assert!(!files.iter().any(|f| f.as_str().unwrap().contains("node_modules")));
    assert!(!files.iter().any(|f| f.as_str().unwrap().contains("target")));

    // Traversal outside repo_root is denied.
    let escape_resp = client
        .get(format!(
            "{}/api/code/sessions/{s1}/files?path=../../data",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert!(
        escape_resp.status() == 400 || escape_resp.status() == 403,
        "expected 400/403 on escaped path, got {}",
        escape_resp.status()
    );
}
