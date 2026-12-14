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
    let code_section = if code_enabled {
        "enabled = true\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n"
    } else {
        "enabled = false\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n"
    };
    spawn_code_server_with_section(label, "./workspace", code_section, backend).await
}

async fn spawn_code_server_with_section(
    label: &str,
    workspace_rel: &str,
    code_section: &str,
    backend: Option<Arc<dyn LlmBackend>>,
) -> TestServer {
    let tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("data");
    let ws = tmp.path().join(workspace_rel);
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
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"{workspace_rel}\"\nbots_dir = \"./bots\"\ntemplates_dir = \"./templates\"\n\n[code]\n{code_section}"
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

#[tokio::test]
async fn code_picker_accepts_outside_workspace_and_file_pick_and_refuses_protected_roots() {
    let backend = Arc::new(FakeCodeLlm::with_responses(Vec::new()));
    let srv = spawn_test_server("picker_outside", true, Some(backend)).await;
    let client = reqwest::Client::new();

    // Outside-workspace project directory under temp (not under maos-workspace, and not protected).
    let external = TempDirGuard::new("external_proj");
    let src_dir = external.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("main.rs"), "fn main() {}\n").unwrap();

    // 1. Admin picks folder outside maos-workspace -> 200 and session uses external dir as repo_root.
    let dir_resp = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": external.path().to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        dir_resp.status(),
        200,
        "admin picking non-refused folder outside maos-workspace must succeed: {}",
        dir_resp.text().await.unwrap()
    );
    let dir_json: Value = dir_resp.json().await.unwrap();
    assert!(
        dir_json["repo_root"]
            .as_str()
            .unwrap()
            .ends_with(external.path().file_name().unwrap().to_str().unwrap()),
        "expected picked folder as repo_root, got {dir_json:?}"
    );

    // 2. Admin picks a single file -> opens parent dir (or containing repo root) and pins that file as focus.
    let main_file = src_dir.join("main.rs");
    let file_resp = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": main_file.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(file_resp.status(), 200);
    let file_json: Value = file_resp.json().await.unwrap();
    assert_eq!(
        file_json["pinned_file"].as_str(),
        Some("main.rs"),
        "picking a single file must return pinned_file focus: {file_json:?}"
    );
    let file_sid = file_json["session_id"].as_str().unwrap();

    // Traversal `..` outside the picked root is still denied.
    let esc = client
        .get(format!("{}/api/code/sessions/{file_sid}/files?path=..", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert!(esc.status() == 400 || esc.status() == 403);

    // 3. Refused protected roots: C:\, C:\Windows, %USERPROFILE%, AppData, MAOS data_dir.
    let mut refused = vec![
        srv._tmp.path().join("data").to_string_lossy().into_owned(),
    ];
    #[cfg(windows)]
    {
        refused.push(r"C:\".to_owned());
        refused.push(r"C:\Windows".to_owned());
        if let Ok(pf) = std::env::var("ProgramFiles") {
            refused.push(pf);
        }
        if let Ok(up) = std::env::var("USERPROFILE") {
            let appdata = std::path::PathBuf::from(&up).join("AppData");
            refused.push(up);
            refused.push(appdata.to_string_lossy().into_owned());
        }
        if let Ok(ad) = std::env::var("APPDATA") {
            refused.push(ad);
        }
        if let Ok(lad) = std::env::var("LOCALAPPDATA") {
            refused.push(lad);
        }
    }
    for bad in refused {
        let r = client
            .post(format!("{}/api/code/sessions", srv.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .json(&json!({ "workspace": bad }))
            .send()
            .await
            .unwrap();
        assert!(
            r.status() == 400 || r.status() == 403,
            "refused root {bad} must be denied, got {}",
            r.status()
        );
    }
}

#[tokio::test]
async fn code_terminal_runs_command_streams_sse_audits_and_cancels() {
    let backend = Arc::new(FakeCodeLlm::with_responses(Vec::new()));
    let srv = spawn_test_server("code_terminal", true, Some(backend)).await;
    let client = reqwest::Client::new();

    let non_admin_tok = "non-admin-term-tok";
    srv.state
        .users
        .add_user(
            &NewUser::new(
                "usr_non_admin_term",
                "Viewer",
                vec!["ops".into()],
                vec!["internal".into()],
                non_admin_tok,
            )
            .unwrap(),
        )
        .unwrap();

    // Non-admin gets 403 on terminal.
    let na = client
        .post(format!("{}/api/code/sessions/cs_any/terminal", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {non_admin_tok}"))
        .json(&json!({ "command": "echo hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(na.status(), 403);

    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();

    // Run `echo hi` in session root.
    let term_resp = client
        .post(format!("{}/api/code/sessions/{sid}/terminal", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "command": "echo hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(term_resp.status(), 200);
    let term_json: Value = term_resp.json().await.unwrap();
    assert_eq!(term_json["exit_code"], 0);
    assert!(
        term_json["output"].as_str().unwrap_or("").contains("hi"),
        "expected stdout 'hi', got: {term_json:?}"
    );

    // Check SSE includes terminal_started, terminal_output, terminal_exited.
    let sse_resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        async {
            let mut resp = client
                .get(format!("{}/api/code/sessions/{sid}/events?after=0", srv.base_url))
                .header(AUTHORIZATION, format!("Bearer {}", srv.token))
                .send()
                .await
                .unwrap();
            let mut raw = String::new();
            while let Ok(Ok(Some(bytes))) = tokio::time::timeout(
                std::time::Duration::from_millis(300),
                resp.chunk(),
            )
            .await
            {
                raw.push_str(&String::from_utf8_lossy(&bytes));
                if raw.contains("terminal_exited") {
                    break;
                }
            }
            raw
        },
    )
    .await
    .unwrap();
    let frames = parse_sse_frames(&sse_resp);
    assert!(frames.iter().any(|f| f.event == "terminal_started"));
    assert!(frames.iter().any(|f| f.event == "terminal_output"));
    assert!(frames.iter().any(|f| f.event == "terminal_exited"));

    // Long-running command is killed cleanly via POST .../terminal/cancel (Ctrl+C).
    let long_cmd = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let client_bg = client.clone();
    let base = srv.base_url.clone();
    let tok = srv.token.clone();
    let sid_owned = sid.to_owned();
    let bg_run = tokio::spawn(async move {
        client_bg
            .post(format!("{base}/api/code/sessions/{sid_owned}/terminal"))
            .header(AUTHORIZATION, format!("Bearer {tok}"))
            .json(&json!({ "command": long_cmd }))
            .send()
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let cancel_resp = client
        .post(format!(
            "{}/api/code/sessions/{sid}/terminal/cancel",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_resp.status(), 200);
    let cancel_json: Value = cancel_resp.json().await.unwrap();
    assert_eq!(cancel_json["cancelled"], true);

    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), bg_run)
        .await
        .expect("long-running command must terminate quickly on cancel")
        .unwrap()
        .unwrap();
    assert_eq!(finished.status(), 200);
    let fin_json: Value = finished.json().await.unwrap();
    assert_eq!(fin_json["cancelled"], true);
}

#[tokio::test]
async fn code_editor_confines_reads_and_writes_and_saves_atomically() {
    let srv = spawn_test_server("editor_api", true, Some(Arc::new(FakeCodeLlm::with_responses(Vec::new())))).await;
    let client = reqwest::Client::new();
    let session: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send().await.unwrap().json().await.unwrap();
    let sid = session["session_id"].as_str().unwrap();
    let read_url = format!("{}/api/code/sessions/{sid}/file", srv.base_url);
    let get_file = |path: &str| client.get(&read_url).header(AUTHORIZATION, format!("Bearer {}", srv.token)).query(&[("path", path)]);
    let put_file = |path: &str, content: &str, base_sha256: Option<&str>| client.put(&read_url).header(AUTHORIZATION, format!("Bearer {}", srv.token)).json(&json!({"path": path, "content": content, "base_sha256": base_sha256}));

    let initial = get_file("src/lib.rs").send().await.unwrap();
    assert_eq!(initial.status(), 200);
    let initial: Value = initial.json().await.unwrap();
    let base = initial["sha256"].as_str().unwrap();
    assert!(initial["content"].as_str().unwrap().contains("a - b"));
    let saved = put_file("src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\r\n    a + b\r\n}\r\n", Some(base)).send().await.unwrap();
    assert_eq!(saved.status(), 200);
    assert_eq!(fs::read(srv._tmp.path().join("workspace/repo/src/lib.rs")).unwrap(), b"pub fn add(a: i32, b: i32) -> i32 {\r\n    a + b\r\n}\r\n");
    let stale = put_file("src/lib.rs", "overwritten", Some(base)).send().await.unwrap();
    assert_eq!(stale.status(), 409);
    assert!(stale.text().await.unwrap().contains("file changed on disk"));

    for path in ["../outside", ".git/config"] {
        let result = get_file(path).send().await.unwrap();
        assert!(result.status() == 400 || result.status() == 403, "path {path} was not confined");
        let result = put_file(path, "bad", None).send().await.unwrap();
        assert!(result.status() == 400 || result.status() == 403, "path {path} was not confined");
    }
    let too_large = "x".repeat(2 * 1024 * 1024 + 1);
    assert_eq!(put_file("src/large.txt", &too_large, None).send().await.unwrap().status(), 413);
    fs::write(srv._tmp.path().join("workspace/repo/src/large.bin"), too_large.as_bytes()).unwrap();
    assert_eq!(get_file("src/large.bin").send().await.unwrap().status(), 413);
    assert_eq!(put_file("src/binary.txt", "a\0b", None).send().await.unwrap().status(), 422);
    fs::write(srv._tmp.path().join("workspace/repo/src/binary.bin"), [0, 159, 146, 150]).unwrap();
    assert_eq!(get_file("src/binary.bin").send().await.unwrap().status(), 422);

    let non_admin = "non-admin-editor-token";
    srv.state.users.add_user(&NewUser::new("usr_non_admin_editor", "Viewer", vec!["ops".into()], vec!["internal".into()], non_admin).unwrap()).unwrap();
    assert_eq!(client.get(&read_url).header(AUTHORIZATION, format!("Bearer {non_admin}")).query(&[("path", "src/lib.rs")]).send().await.unwrap().status(), 403);
    assert_eq!(client.put(&read_url).header(AUTHORIZATION, format!("Bearer {non_admin}")).json(&json!({"path":"src/lib.rs","content":"x","base_sha256":base})).send().await.unwrap().status(), 403);

    #[cfg(unix)]
    let junction_created = std::os::unix::fs::symlink(srv._tmp.path(), srv._tmp.path().join("workspace/repo/junction")).is_ok();
    #[cfg(windows)]
    let junction_created = std::os::windows::fs::symlink_dir(srv._tmp.path(), srv._tmp.path().join("workspace/repo/junction")).is_ok();
    if junction_created {
        let result = get_file("junction/data").send().await.unwrap();
        assert!(result.status() == 400 || result.status() == 403);
        let result = put_file("junction/new.txt", "blocked", None).send().await.unwrap();
        assert!(result.status() == 400 || result.status() == 403);
    }
    let src = srv._tmp.path().join("workspace/repo/src");
    assert!(fs::read_dir(src).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}

fn displayed_test_path(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

#[tokio::test]
async fn code_workspace_omitted_uses_workspace_root_without_doubling() {
    // Bug 1: with no repo_root configured, an omitted workspace must resolve to
    // workspace_root itself — never workspace_root joined with "maos-workspace".
    let srv = spawn_code_server_with_section(
        "ws_default_root",
        "./ws/maos-workspace",
        "enabled = true\ncontext_window = 16384\n",
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "omitted workspace must resolve to the default root");
    let sess: Value = resp.json().await.unwrap();
    let repo_str = sess["repo_root"].as_str().unwrap();
    assert!(
        !repo_str.contains("maos-workspace/maos-workspace")
            && !repo_str.contains(r"maos-workspace\maos-workspace"),
        "doubled default root: {repo_str}"
    );
    let canon = fs::canonicalize(srv._tmp.path().join("ws/maos-workspace")).unwrap();
    assert_eq!(repo_str, displayed_test_path(&canon));
}

#[tokio::test]
async fn code_workspace_absolute_pick_and_reopen_do_not_double() {
    let srv = spawn_test_server(
        "ws_pick_abs",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();

    // (b) Picking an absolute root ending in maos-workspace keeps it exactly.
    let ext = TempDirGuard::new("ws_pick_external");
    let root = ext.path().join("maos-workspace");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();

    let first = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": root.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    let first_json: Value = first.json().await.unwrap();
    let picked = first_json["repo_root"].as_str().unwrap().to_owned();
    let canon = displayed_test_path(&fs::canonicalize(&root).unwrap());
    assert_eq!(picked, canon, "absolute pick must set the root exactly");
    assert!(
        !picked.contains("maos-workspace/maos-workspace")
            && !picked.contains(r"maos-workspace\maos-workspace"),
        "doubled picked root: {picked}"
    );

    // (c) Re-opening the Recent root (re-sending the resolved root) is stable.
    let second = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": picked.clone() }))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 200);
    let second_json: Value = second.json().await.unwrap();
    assert_eq!(second_json["repo_root"].as_str().unwrap(), picked);
}

#[tokio::test]
async fn code_workspace_blank_and_relative_paths_rejected() {
    let srv = spawn_test_server(
        "ws_bad_paths",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();

    // (d) Blank or relative non-'..' workspace paths are 400, not silent defaults.
    for bad in ["", "   ", "src", "sub/dir", "notes.md"] {
        let resp = client
            .post(format!("{}/api/code/sessions", srv.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .json(&json!({ "workspace": bad }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "workspace {bad:?} must be rejected with 400");
        let body = resp.text().await.unwrap();
        assert!(body.contains("workspace"), "unexpected body for {bad:?}: {body}");
    }
    let rel = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": "src" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rel.status(), 400);
    assert!(rel.text().await.unwrap().contains("absolute path"));

    // '..' traversal keeps its existing 403 behavior.
    let trav = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": "../outside" }))
        .send()
        .await
        .unwrap();
    assert_eq!(trav.status(), 403);
}

#[tokio::test]
async fn code_fixture_tree_lists_real_files_with_excludes() {
    // (e) + tree excludes: real files listed; target/, node_modules/, .git/,
    // .gitignore'd entries hidden.
    let srv = spawn_test_server(
        "ws_tree_fixture",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();
    let repo = srv._tmp.path().join("workspace/repo");
    fs::write(repo.join("README.md"), "# Fixture\n").unwrap();
    fs::create_dir_all(repo.join("docs")).unwrap();
    fs::write(repo.join("docs/guide.md"), "guide\n").unwrap();
    fs::write(repo.join("src/extra.rs"), "pub fn extra() {}\n").unwrap();
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::write(repo.join("target/debug/out"), "bin").unwrap();
    fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    fs::write(repo.join("node_modules/pkg/index.js"), "module.exports={};").unwrap();
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".git/config"), "[core]\n").unwrap();
    fs::write(repo.join(".gitignore"), "ignored.log\nbuild/\n").unwrap();
    fs::write(repo.join("ignored.log"), "noise\n").unwrap();
    fs::create_dir_all(repo.join("build")).unwrap();
    fs::write(repo.join("build/out.txt"), "noise\n").unwrap();

    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();

    let files_resp = client
        .get(format!("{}/api/code/sessions/{sid}/files?depth=3", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(files_resp.status(), 200);
    let files_json: Value = files_resp.json().await.unwrap();
    let files = files_json["files"].as_array().unwrap();
    for want in ["src/lib.rs", "src/extra.rs", "README.md", "docs/guide.md"] {
        assert!(files.iter().any(|f| f == want), "missing {want}: {files:?}");
    }
    for f in files {
        let s = f.as_str().unwrap();
        assert!(
            s != ".git" && !s.starts_with(".git/") && !s.starts_with("target/") && !s.starts_with("node_modules/") && s != "ignored.log" && !s.starts_with("build/"),
            "excluded path leaked: {s}"
        );
    }
}

#[tokio::test]
async fn code_sessions_report_git_branch() {
    let srv = spawn_test_server(
        "ws_git_branch",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();
    let repo = srv._tmp.path().join("workspace/repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/login\n").unwrap();

    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();
    assert_eq!(sess["git_branch"], json!("feature/login"));

    let detail: Value = client
        .get(format!("{}/api/code/sessions/{sid}", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["session_id"], json!(sid));
    assert_eq!(detail["git_branch"], json!("feature/login"));

    // Detached HEAD reports the short 7-char sha.
    fs::write(
        repo.join(".git/HEAD"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    let detached: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detached["git_branch"], json!("0123456"));

    // A directory that is not a git repo reports null.
    let plain = TempDirGuard::new("ws_git_plain");
    fs::create_dir_all(plain.path().join("src")).unwrap();
    fs::write(plain.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let nogit: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "workspace": plain.path().to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(nogit["git_branch"].is_null(), "expected null branch, got {nogit:?}");
}

#[tokio::test]
async fn code_search_requires_admin_and_confines_paths() {
    let srv = spawn_test_server(
        "ws_search_acl",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();

    // Non-admin is refused before any session lookup.
    let non_admin = "non-admin-search-token";
    srv.state
        .users
        .add_user(&NewUser::new("usr_non_admin_search", "Viewer", vec!["ops".into()], vec!["internal".into()], non_admin).unwrap())
        .unwrap();
    let denied = client
        .get(format!("{}/api/code/sessions/cs_nope/search?q=x", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {non_admin}"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);

    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();

    // Missing / blank query is 400.
    for qs in ["", "   "] {
        let r = client
            .get(format!("{}/api/code/sessions/{sid}/search", srv.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .query(&[("q", qs)])
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "blank query must be 400");
    }
    let missing = client
        .get(format!("{}/api/code/sessions/{sid}/search", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 400);

    // The query is a literal string, never a path: even ".." searches literally.
    let literal = client
        .get(format!("{}/api/code/sessions/{sid}/search", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .query(&[("q", "..")])
        .send()
        .await
        .unwrap();
    assert_eq!(literal.status(), 200);
}

#[tokio::test]
async fn code_search_literal_caps_binary_and_case_toggle() {
    let srv = spawn_test_server(
        "ws_search_caps",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();
    let repo = srv._tmp.path().join("workspace/repo");
    fs::write(
        repo.join("a.txt"),
        "alpha first\nHello World\nhello again\nHELLO up\nMiXeD token here\na needle in hay\n",
    )
    .unwrap();
    let big: String = (0..600).map(|i| format!("filler needle {i}\n")).collect();
    fs::write(repo.join("big.rs"), big).unwrap();
    fs::write(repo.join("binary.bin"), [0, 159, 146, 150, 110, 101, 101, 100, 108, 101]).unwrap();
    let large = "x".repeat(2 * 1024 * 1024 + 10);
    fs::write(repo.join("large.txt"), large.as_bytes()).unwrap();
    fs::create_dir_all(repo.join("target")).unwrap();
    fs::write(repo.join("target/skip.rs"), "needle in target\n").unwrap();
    fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(repo.join("ignored.txt"), "needle ignored\n").unwrap();

    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();
    let search = |q: &str, case: Option<bool>| {
        let mut req = client
            .get(format!("{}/api/code/sessions/{sid}/search", srv.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .query(&[("q", q)]);
        if let Some(c) = case {
            req = req.query(&[("case_sensitive", if c { "true" } else { "false" })]);
        }
        req
    };

    // 600 big.rs lines + 1 a.txt line: capped at 500 with truncated set.
    let capped: Value = search("needle", None).send().await.unwrap().json().await.unwrap();
    let capped_matches = capped["matches"].as_array().unwrap();
    assert_eq!(capped_matches.len(), 500);
    assert_eq!(capped["truncated"], true);
    assert!(capped_matches.iter().any(|m| m["path"] == json!("a.txt")
        && m["line"] == json!(6)
        && m["column"] == json!(3)));
    for bad in ["binary.bin", "large.txt", "target/skip.rs", "ignored.txt"] {
        assert!(
            !capped_matches.iter().any(|m| m["path"].as_str().unwrap().contains(bad)),
            "{bad} must be skipped: {capped_matches:?}"
        );
    }

    // Case toggle: insensitive finds the mixed-case line, sensitive misses it.
    let ci: Value = search("mixed", Some(false)).send().await.unwrap().json().await.unwrap();
    assert_eq!(ci["matches"].as_array().unwrap().len(), 1);
    assert_eq!(ci["truncated"], false);
    let cs: Value = search("mixed", Some(true)).send().await.unwrap().json().await.unwrap();
    assert_eq!(cs["matches"].as_array().unwrap().len(), 0);
    assert_eq!(cs["truncated"], false);
    let exact: Value = search("MiXeD", Some(true)).send().await.unwrap().json().await.unwrap();
    assert_eq!(exact["matches"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn code_search_file_cap_truncates() {
    let srv = spawn_test_server(
        "ws_search_filecap",
        true,
        Some(Arc::new(FakeCodeLlm::with_responses(Vec::new()))),
    )
    .await;
    let client = reqwest::Client::new();
    let repo = srv._tmp.path().join("workspace/repo");
    for i in 0..210 {
        fs::write(repo.join(format!("cap_{i:03}.txt")), "cap token here\n").unwrap();
    }
    let sess: Value = client
        .post(format!("{}/api/code/sessions", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["session_id"].as_str().unwrap();
    let res: Value = client
        .get(format!("{}/api/code/sessions/{sid}/search", srv.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .query(&[("q", "cap token")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let matches = res["matches"].as_array().unwrap();
    // The 200-file scan cap fires before the 500-match cap: exactly the first
    // 200 matching files are reported and `truncated` is set.
    assert_eq!(matches.len(), 200);
    assert_eq!(res["truncated"], true);
}
