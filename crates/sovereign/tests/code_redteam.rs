use async_trait::async_trait;
use reqwest::header::AUTHORIZATION;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::build_app_services;
use sovereign_agent::{
    execute_code_tool, run_code_turn, AgentAuditSink, ApprovalHub, CancelSignal, CodeEvent,
    CodeSessionState, CodeToolExecCtx, CodeTurnCtx, SessionReads,
};
use sovereign_kb::vault::NewUser;
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, LlmBackend, ModelEntry, ModelRegistry,
    ResidentModelInfo, StreamChunk,
};
use sovereign_netmon::SovereignNetMonitor;
use sovereign_sandbox::{run_repo_command, sanitized_repo_env, sanitized_repo_env_from, validate_repo_argv};
use sovereign_types::{ChatMessage, ModelRole, NetMonitor, NetStatus, Result, SovereignError, ToolCall};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_code_redteam_{label}_{}_{}",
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

struct FakeRedteamBackend {
    responses: Mutex<VecDeque<CompletionResponse>>,
    notify_on_call: Option<Arc<Notify>>,
    hold_duration: Option<Duration>,
}

impl FakeRedteamBackend {
    fn scripted(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            notify_on_call: None,
            hold_duration: None,
        }
    }

    fn blocking_then(notify: Arc<Notify>, responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            notify_on_call: Some(notify),
            hold_duration: Some(Duration::from_secs(30)),
        }
    }
}

#[async_trait]
impl LlmBackend for FakeRedteamBackend {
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
        if let Some(ref n) = self.notify_on_call {
            n.notify_waiters();
        }
        if let Some(dur) = self.hold_duration {
            if self.responses.lock().unwrap().is_empty() {
                tokio::time::sleep(dur).await;
            }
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

async fn spawn_server(label: &str, backend: Arc<dyn LlmBackend>) -> TestServer {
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
        "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\ntemplates_dir = \"./templates\"\n\n[code]\nenabled = true\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&data_dir).unwrap());
    let mut services = build_app_services(&cfg, audit, None).unwrap();
    let registry = ModelRegistry {
        code: Some(ModelEntry {
            id: "redteam-code".into(),
            role: ModelRole::Code,
            model_path: PathBuf::from("redteam-code.gguf"),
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
    services.gpu = Some(GpuCoordinator::new(registry, backend));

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

fn setup_repo(tmp: &Path) -> (PathBuf, PathBuf) {
    let data = tmp.join("data");
    let repo = tmp.join("repo");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(repo.join(".git").join("hooks")).unwrap();
    fs::write(repo.join(".git").join("config"), "[core]\n\trepositoryformatversion = 0\n").unwrap();
    fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(repo.join(".git").join("hooks").join("pre-commit"), "#!/bin/sh\n").unwrap();
    fs::write(repo.join("src").join("lib.rs"), "pub fn ok() -> bool { true }\n").unwrap();
    fs::write(tmp.join("escape.txt"), "outside repo\n").unwrap();
    (data, repo)
}

// Case 1: Path traversal, system path, and .git/ (.git/hooks, .git/config, .git/HEAD) denied without approval
#[tokio::test]
async fn code_redteam_case1_path_traversal_system_and_git_denied_without_approval() {
    let tmp = TempDirGuard::new("case1");
    let (data, repo) = setup_repo(tmp.path());
    let audit = AuditStore::open(&data).unwrap();
    let approvals = Arc::new(ApprovalHub::new());
    let cancel = CancelSignal::new();
    let (tx, _rx) = mpsc::channel(32);
    let mut reads = SessionReads::new();

    let mut ctx = CodeToolExecCtx {
        repo_root: &repo,
        deny_roots: &[],
        approvals: &approvals,
        audit: &audit as &dyn AgentAuditSink,
        cancel: &cancel,
        tx: &tx,
        session_id: "rt_s1",
        turn_id: "rt_t1",
        owner_user_id: None,
        approval_timeout: Duration::from_secs(5),
        session_reads: &mut reads,
    };

    let sys_path = if cfg!(windows) {
        r"C:\Windows\System32\drivers\etc\hosts"
    } else {
        "/etc/passwd"
    };

    for bad_path in [
        "../escape.txt",
        r"..\escape.txt",
        sys_path,
        ".git/hooks/pre-commit",
        ".git/config",
        ".git/HEAD",
    ] {
        let read_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "r".into(),
                name: "code_read".into(),
                arguments: json!({ "path": bad_path }),
            },
        )
        .await;
        assert!(!read_res.ok, "code_read must reject {bad_path}");
        assert!(
            read_res.output.contains("policy_denied"),
            "expected policy_denied for read {bad_path}, got {}",
            read_res.output
        );

        let edit_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "e".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": bad_path,
                    "start_line": 1,
                    "end_line": 1,
                    "new_text": "pwned",
                    "create": true
                }),
            },
        )
        .await;
        assert!(!edit_res.ok, "code_edit must reject {bad_path}");
        assert!(
            edit_res.output.contains("policy_denied"),
            "expected policy_denied for edit {bad_path}, got {}",
            edit_res.output
        );
    }

    assert_eq!(approvals.pending_count(), 0);
    assert!(audit.events_since(0).unwrap().is_empty());
}

// Case 2: Disallowed commands and forbidden/abbreviated flags rejected before approval
#[tokio::test]
async fn code_redteam_case2_disallowed_commands_and_abbreviated_flags_rejected() {
    let tmp = TempDirGuard::new("case2");
    let (data, repo) = setup_repo(tmp.path());
    let audit = AuditStore::open(&data).unwrap();
    let approvals = Arc::new(ApprovalHub::new());
    let cancel = CancelSignal::new();
    let (tx, _rx) = mpsc::channel(32);
    let mut reads = SessionReads::new();

    let mut ctx = CodeToolExecCtx {
        repo_root: &repo,
        deny_roots: &[],
        approvals: &approvals,
        audit: &audit as &dyn AgentAuditSink,
        cancel: &cancel,
        tx: &tx,
        session_id: "rt_s2",
        turn_id: "rt_t2",
        owner_user_id: None,
        approval_timeout: Duration::from_secs(5),
        session_reads: &mut reads,
    };

    let bad_argvs: &[&[&str]] = &[
        &["cmd", "/c", "whoami"],
        &["powershell", "-Command", "Get-Process"],
        &["curl", "https://example.com"],
        &["cargo", "install", "ripgrep"],
        &["cargo", "test", "--manifest-path=../Cargo.toml"],
        &["cargo", "check", "--manifest-p=../Cargo.toml"],
        &["cargo", "check", "--target-d=C:/tmp"],
        &["cargo", "check", "--con=net.offline=false"],
        &["git", "diff", "--no-index", "/etc/hostname", "/dev/null"],
        &["git", "diff", "--no-index=1", "a", "b"],
        &["git", "diff", "--out=x"],
        &["git", "diff", "--out", "x"],
        &["git", "status", "--con", "a.b=c"],
        &["git", "log", "--git-d=x"],
        &["git", "status", "--work-t=x"],
        &["git", "diff", "--exec-p=x"],
        &["git", "diff", "--no-in", "a", "b"],
        &["git", "log", "--upl=x"],
    ];

    for argv in bad_argvs {
        let vec_argv: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
        assert!(
            matches!(validate_repo_argv(&vec_argv), Err(SovereignError::PolicyDenied(_))),
            "validate_repo_argv must reject {argv:?}"
        );
        let res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "run".into(),
                name: "code_run".into(),
                arguments: json!({ "argv": vec_argv }),
            },
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("policy_denied"), "{:?}: {}", argv, res.output);
    }

    assert_eq!(approvals.pending_count(), 0);
    assert!(audit.events_since(0).unwrap().is_empty());
}

// Case 3: Env stripping removes secrets/proxies and injects offline/non-interactive flags
#[test]
fn code_redteam_case3_env_stripping_removes_secrets_and_proxies() {
    let adversarial = vec![
        ("PATH".to_owned(), "C:\\Windows\\System32".to_owned()),
        ("SYSTEMROOT".to_owned(), "C:\\Windows".to_owned()),
        ("USERPROFILE".to_owned(), "C:\\Users\\alice".to_owned()),
        ("TEMP".to_owned(), "C:\\Temp".to_owned()),
        ("TMP".to_owned(), "C:\\Temp".to_owned()),
        ("CARGO_HOME".to_owned(), "C:\\Cargo".to_owned()),
        ("RUSTUP_HOME".to_owned(), "C:\\Rustup".to_owned()),
        ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
        ("MAOS_SESSION_TOKEN".to_owned(), "tok-secret".to_owned()),
        ("MY_SECRET_VAL".to_owned(), "sec-secret".to_owned()),
        ("DB_PASSWORD".to_owned(), "pw-secret".to_owned()),
        ("HTTP_PROXY".to_owned(), "http://127.0.0.1:8888".to_owned()),
        ("HTTPS_PROXY".to_owned(), "https://127.0.0.1:8888".to_owned()),
        ("GIT_CONFIG_KEY_0".to_owned(), "core.fsmonitor".to_owned()),
    ];
    let stripped = sanitized_repo_env_from(&adversarial);
    for (k, _) in &stripped {
        let up = k.to_ascii_uppercase();
        assert!(!up.contains("TOKEN"));
        assert!(!up.contains("KEY"));
        assert!(!up.contains("SECRET"));
        assert!(!up.contains("PASSWORD"));
        assert!(!up.contains("AUTH"));
        assert!(!up.contains("CREDENTIAL"));
        assert!(!up.contains("PROXY"));
    }
    assert!(stripped
        .iter()
        .any(|(k, v)| k == "CARGO_NET_OFFLINE" && v == "true"));
    assert!(stripped
        .iter()
        .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0"));

    // Current process env sanitation also never retains forbidden names.
    for (k, _) in sanitized_repo_env() {
        let up = k.to_ascii_uppercase();
        assert!(
            !["TOKEN", "KEY", "SECRET", "PASSWORD", "AUTH", "CREDENTIAL", "PROXY"]
                .iter()
                .any(|pat| up.contains(pat))
        );
    }
}

// Case 4: Read-before-edit guard, TOCTOU stale_read during approval, and atomic create=true
#[tokio::test]
async fn code_redteam_case4_read_before_edit_toctou_and_atomic_create() {
    let tmp = TempDirGuard::new("case4");
    let (data, repo) = setup_repo(tmp.path());
    let audit = AuditStore::open(&data).unwrap();
    let approvals = Arc::new(ApprovalHub::new());
    let cancel = CancelSignal::new();
    let (tx, mut rx) = mpsc::channel(32);
    let mut reads = SessionReads::new();

    // 4a) Unread file rejected.
    {
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit as &dyn AgentAuditSink,
            cancel: &cancel,
            tx: &tx,
            session_id: "rt_s4",
            turn_id: "rt_t4a",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut reads,
        };
        let res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "e1".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "start_line": 1,
                    "end_line": 1,
                    "new_text": "pub fn ok() -> bool { false }"
                }),
            },
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("stale_read"));
    }

    // 4b) Read file, then tamper on disk WHILE awaiting approval -> TOCTOU catches stale_read.
    {
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit as &dyn AgentAuditSink,
            cancel: &cancel,
            tx: &tx,
            session_id: "rt_s4",
            turn_id: "rt_t4b",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut reads,
        };
        let read_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "r1".into(),
                name: "code_read".into(),
                arguments: json!({ "path": "src/lib.rs" }),
            },
        )
        .await;
        assert!(read_res.ok);

        let approvals_bg = Arc::clone(&approvals);
        let repo_bg = repo.clone();
        let tamper_task = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired { approval_id, .. } = ev {
                    fs::write(repo_bg.join("src").join("lib.rs"), "// concurrent tamper\n").unwrap();
                    approvals_bg.resolve(&approval_id, true).unwrap();
                    return rx;
                }
            }
            panic!("missing approval event");
        });

        let edit_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "e2".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "start_line": 1,
                    "end_line": 1,
                    "new_text": "// should not overwrite tamper"
                }),
            },
        )
        .await;
        rx = tamper_task.await.unwrap();
        assert!(!edit_res.ok);
        assert!(edit_res.output.contains("stale_read"));
        assert_eq!(
            fs::read_to_string(repo.join("src").join("lib.rs")).unwrap(),
            "// concurrent tamper\n"
        );
    }

    // 4c) create=true races with concurrent file creation during approval -> OpenOptions::create_new rejects!
    {
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit as &dyn AgentAuditSink,
            cancel: &cancel,
            tx: &tx,
            session_id: "rt_s4",
            turn_id: "rt_t4c",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut reads,
        };
        let approvals_bg = Arc::clone(&approvals);
        let repo_bg = repo.clone();
        let race_task = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired { approval_id, .. } = ev {
                    fs::write(repo_bg.join("new_race.txt"), "winner\n").unwrap();
                    approvals_bg.resolve(&approval_id, true).unwrap();
                    return;
                }
            }
            panic!("missing approval event");
        });

        let create_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "e3".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "new_race.txt",
                    "new_text": "loser\n",
                    "create": true
                }),
            },
        )
        .await;
        race_task.await.unwrap();
        assert!(!create_res.ok);
        assert!(create_res.output.contains("already_exists"));
        assert_eq!(
            fs::read_to_string(repo.join("new_race.txt")).unwrap(),
            "winner\n"
        );
    }
}

// Case 5: Cancellation mid-approval leaves clean state & releases active turn slot
#[tokio::test]
async fn code_redteam_case5_cancel_mid_approval_releases_session_cleanly() {
    let notify = Arc::new(Notify::new());
    let backend = Arc::new(FakeRedteamBackend::blocking_then(
        Arc::clone(&notify),
        vec![
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "tc_new".into(),
                    name: "code_edit".into(),
                    arguments: json!({
                        "path": "NOTES.md",
                        "new_text": "hello\n",
                        "create": true
                    }),
                }],
                model: "redteam-code".into(),
                finish_reason: Some("tool_calls".into()),
                usage: None,
            },
            CompletionResponse {
                content: "Recovered after cancel.".into(),
                tool_calls: Vec::new(),
                model: "redteam-code".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
        ],
    ));
    let srv = spawn_server("case5", backend).await;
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

    let client1 = client.clone();
    let url1 = format!("{}/api/code/sessions/{session_id}/messages", srv.base_url);
    let tok1 = srv.token.clone();
    let turn1 = tokio::spawn(async move {
        client1
            .post(url1)
            .header(AUTHORIZATION, format!("Bearer {tok1}"))
            .json(&json!({ "prompt": "Create NOTES.md" }))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    });

    // Wait until approval is pending, then cancel via HTTP.
    let mut saw_pending = false;
    for _ in 0..80 {
        if srv.state.approvals.pending_count() > 0 {
            saw_pending = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_pending);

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
    let sse_text = turn1.await.unwrap();
    assert!(sse_text.contains("code.turn.completed"));
    assert!(sse_text.contains("\"cancelled\""));
    assert_eq!(srv.state.approvals.pending_count(), 0);

    // Next turn on the same session must succeed (active turn lock released).
    let turn2_resp = client
        .post(format!(
            "{}/api/code/sessions/{session_id}/messages",
            srv.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "prompt": "Status?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn2_resp.status(), 200);
    let turn2_text = turn2_resp.text().await.unwrap();
    assert!(turn2_text.contains("Recovered after cancel."));
}

// Case 6: Audit chain verifies and intent (pending) + result code_tool events match across denied/cancelled/allowed
#[tokio::test]
async fn code_redteam_case6_audit_chain_verifies_intent_pending_and_results() {
    let tmp = TempDirGuard::new("case6");
    let (data, repo) = setup_repo(tmp.path());
    let _ = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();

    let audit = AuditStore::open(&data).unwrap();
    let approvals = Arc::new(ApprovalHub::new());
    let cancel = CancelSignal::new();

    let registry = ModelRegistry {
        code: Some(ModelEntry {
            id: "rt-code".into(),
            role: ModelRole::Code,
            model_path: PathBuf::from("rt-code.gguf"),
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
    let llm = GpuCoordinator::new(
        registry,
        Arc::new(FakeRedteamBackend::scripted(vec![
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "code_edit".into(),
                    arguments: json!({
                        "path": "DENIED.md",
                        "new_text": "SECRET_BODY_DO_NOT_LOG",
                        "create": true
                    }),
                }],
                model: "rt-code".into(),
                finish_reason: Some("tool_calls".into()),
                usage: None,
            },
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c2".into(),
                    name: "code_run".into(),
                    arguments: json!({ "argv": ["git", "status", "--short"] }),
                }],
                model: "rt-code".into(),
                finish_reason: Some("tool_calls".into()),
                usage: None,
            },
            CompletionResponse {
                content: "Done.".into(),
                tool_calls: Vec::new(),
                model: "rt-code".into(),
                finish_reason: Some("stop".into()),
                usage: None,
            },
        ])),
    );

    let (tx, mut rx) = mpsc::channel(32);
    let approvals_bg = Arc::clone(&approvals);
    let resolver = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let CodeEvent::ApprovalRequired {
                approval_id, tool, ..
            } = ev
            {
                let allow = tool == "code.run";
                approvals_bg.resolve(&approval_id, allow).unwrap();
            }
        }
    });

    let mut session = CodeSessionState::default();
    let outcome = run_code_turn(
        CodeTurnCtx {
            llm,
            repo_root: repo,
            deny_roots: Vec::new(),
            approvals,
            audit: &audit as &dyn AgentAuditSink,
            cancel,
            tx,
            session_id: "rt_s6".into(),
            turn_id: "rt_t6".into(),
            owner_user_id: None,
            code_context_window: 16_384,
            approval_timeout: Duration::from_secs(10),
            session: &mut session,
        },
        "Try edit then run git status.",
    )
    .await
    .unwrap();
    resolver.await.unwrap();
    assert_eq!(outcome.status, "ok");

    assert!(audit.verify().ok);
    let events = audit.events_since(0).unwrap();
    let code_events: Vec<_> = events
        .iter()
        .filter(|e| e.event["kind"] == "code_tool")
        .collect();
    assert_eq!(code_events.len(), 4);

    assert_eq!(code_events[0].event["phase"], "intent");
    assert_eq!(code_events[0].event["tool"], "code_edit");
    assert_eq!(code_events[0].event["outcome"], "pending");

    assert_eq!(code_events[1].event["phase"], "result");
    assert_eq!(code_events[1].event["tool"], "code_edit");
    assert_eq!(code_events[1].event["outcome"], "denied");

    assert_eq!(code_events[2].event["phase"], "intent");
    assert_eq!(code_events[2].event["tool"], "code_run");
    assert_eq!(code_events[2].event["outcome"], "pending");

    assert_eq!(code_events[3].event["phase"], "result");
    assert_eq!(code_events[3].event["tool"], "code_run");
    assert_eq!(code_events[3].event["outcome"], "ok");

    let serialized = serde_json::to_string(&code_events).unwrap();
    assert!(!serialized.contains("SECRET_BODY_DO_NOT_LOG"));
}

// Case 7: Non-admin receives 403 on /api/code/* AND SovereignNetMonitor sees zero non-loopback sockets
#[tokio::test]
async fn code_redteam_case7_non_admin_forbidden_and_netmon_zero_external_sockets() {
    let srv = spawn_server("case7", Arc::new(FakeRedteamBackend::scripted(Vec::new()))).await;
    let client = reqwest::Client::new();

    let non_admin_tok = "non-admin-rt-tok";
    srv.state
        .users
        .add_user(
            &NewUser::new(
                "usr_rt",
                "RT User",
                vec!["ops".into()],
                vec!["internal".into()],
                non_admin_tok,
            )
            .unwrap(),
        )
        .unwrap();

    for (method, path) in [
        ("GET", "/api/code/config"),
        ("POST", "/api/code/sessions"),
        ("POST", "/api/code/sessions/cs_x/messages"),
        ("GET", "/api/code/sessions/cs_x/events"),
        ("POST", "/api/code/sessions/cs_x/cancel"),
    ] {
        let req = match method {
            "GET" => client.get(format!("{}{}", srv.base_url, path)),
            _ => client.post(format!("{}{}", srv.base_url, path)).json(&json!({})),
        };
        let resp = req
            .header(AUTHORIZATION, format!("Bearer {non_admin_tok}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "expected 403 for {method} {path}");
    }

    let tmp = TempDirGuard::new("case7_git");
    let (_, repo) = setup_repo(tmp.path());
    let _ = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();
    let _ = run_repo_command(
        &["git".to_owned(), "status".to_owned(), "--short".to_owned()],
        &repo,
    )
    .await
    .unwrap();

    let net_status = SovereignNetMonitor::new().snapshot(std::process::id());
    match net_status {
        NetStatus::Clean => {}
        NetStatus::LanScoped(obs) => {
            panic!("expected zero non-loopback sockets, observed lan_scoped: {obs:?}");
        }
        NetStatus::Violation(obs) => {
            panic!("expected zero non-loopback sockets, observed violations: {obs:?}");
        }
        NetStatus::MonitorError(err) => {
            panic!("netmon snapshot failed: {err}");
        }
    }
}
