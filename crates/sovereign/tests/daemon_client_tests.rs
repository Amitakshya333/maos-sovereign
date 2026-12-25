//! Real-daemon integration tests for `sovereign::daemon_client`, `cli_output`,
//! and `terminal_prefs` covering Core, Chat Sessions, Ring, Memory v2, Contacts,
//! Mail, Routines, Inbox/Brief, Vault/Discovery, Code (incl. optimistic sha256 save),
//! Dive (incl. SSE `Last-Event-ID` replay), and `no_proxy` loopback isolation.

use serde_json::json;
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::daemon_client::code::{CodeMessageRequest, SaveCodeFileRequest};
use sovereign::daemon_client::core::{
    ApprovalDecisionRequest, ChatSessionPatch, ChatStreamRequest,
};
use sovereign::daemon_client::dive::{DiveCreateRunRequest, DiveStreamUpdate};
use sovereign::daemon_client::ring::{
    CreateContactRequest, CreateMemoryV2Request, CreateRoutineRequest, InboxResolveRequest,
    InsertTelemetryRequest, PatchContactRequest, PatchMemoryV2Request, PatchRoutineRequest,
    PatchThreadRequest, UpsertMailAccountRequest,
};
use sovereign::daemon_client::vault::CreateVaultSourceRequest;
use sovereign::daemon_client::{DaemonClient, SseFrame};
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::build_app_services;
use sovereign_agent::dive::events::{DiveSseEvent, DiveStateEvent};
use sovereign_types::ArtifactKind;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct TestDaemon {
    root: PathBuf,
    workspace: PathBuf,
    client: DaemonClient,
    state: AppState,
    handle: JoinHandle<()>,
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct FakeLlmBackend;

#[async_trait::async_trait]
impl sovereign_llm::LlmBackend for FakeLlmBackend {
    async fn ensure_loaded(&self, _model: &sovereign_llm::ModelEntry) -> sovereign_types::Result<()> {
        Ok(())
    }

    async fn complete(
        &self,
        model: &sovereign_llm::ModelEntry,
        messages: &[sovereign_types::ChatMessage],
        opts: &sovereign_llm::CompletionOptions,
    ) -> sovereign_types::Result<sovereign_llm::CompletionResponse> {
        self.stream_complete(model, messages, opts, None).await
    }

    async fn stream_complete(
        &self,
        _model: &sovereign_llm::ModelEntry,
        _messages: &[sovereign_types::ChatMessage],
        _opts: &sovereign_llm::CompletionOptions,
        tx: Option<mpsc::UnboundedSender<sovereign_llm::StreamChunk>>,
    ) -> sovereign_types::Result<sovereign_llm::CompletionResponse> {
        let resp = sovereign_llm::CompletionResponse {
            content: "hello from fake llm".to_owned(),
            tool_calls: Vec::new(),
            model: "fake-code".to_owned(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        };
        if let Some(ch) = tx {
            let _ = ch.send(sovereign_llm::StreamChunk::Token(resp.content.clone()));
            let _ = ch.send(sovereign_llm::StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> sovereign_types::Result<()> {
        Ok(())
    }

    async fn resident_info(&self) -> Option<sovereign_llm::ResidentModelInfo> {
        None
    }
}

async fn spawn_full_daemon(label: &str) -> TestDaemon {
    spawn_full_daemon_opt_llm(label, false).await
}

async fn spawn_full_daemon_opt_llm(label: &str, with_llm: bool) -> TestDaemon {
    let root = std::env::temp_dir().join(format!(
        "sovereign-daemon-client-{label}-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let data_dir = root.join("data");
    let workspace = root.join("workspace");
    let code_repo = root.join("code_repo");
    let vault_src = root.join("vault_src");
    let downloads = root.join("downloads");
    let desktop = root.join("desktop");
    for dir in [&data_dir, &workspace, &code_repo, &vault_src, &downloads, &desktop] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(code_repo.join("hello.rs"), "fn main() {}\n").unwrap();
    fs::write(workspace.join("note.txt"), "hello sovereign kb alpha beta\n").unwrap();
    fs::write(vault_src.join("daily.md"), "# Status\nAll systems normal.\n").unwrap();

    let cfg_path = root.join("sovereign.toml");
    let cfg_toml = format!(
        r#"[server]
bind_host = "127.0.0.1"
port = 0
data_dir = "{data}"
workspace_root = "{ws}"

[ring]
enabled = true
allowed_roots = ["downloads={dl}", "desktop={dk}"]

[ring.mail]
enabled = false
reader = "local"
allowed_recipient_domains = ["example.local"]

[vault]
enabled = true

[code]
enabled = true
repo_root = "{repo}"
"#,
        data = data_dir.to_string_lossy().replace('\\', "/"),
        ws = workspace.to_string_lossy().replace('\\', "/"),
        dl = downloads.to_string_lossy().replace('\\', "/"),
        dk = desktop.to_string_lossy().replace('\\', "/"),
        repo = code_repo.to_string_lossy().replace('\\', "/"),
    );
    fs::write(&cfg_path, cfg_toml).unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let mut services = build_app_services(&cfg, audit, None).unwrap();
    if with_llm {
        let registry = sovereign_llm::ModelRegistry {
            code: Some(sovereign_llm::ModelEntry {
                id: "fake-code".into(),
                role: sovereign_types::ModelRole::Code,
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
        let gpu = sovereign_llm::GpuCoordinator::new(registry, Arc::new(FakeLlmBackend));
        services.agent_llm = Some(Arc::new(sovereign_agent::CoordinatorAgentLlm::new(
            Arc::clone(&gpu),
        )));
        services.gpu = Some(gpu);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    let client = DaemonClient::new(format!("http://{addr}"), token).unwrap();
    TestDaemon {
        root,
        workspace,
        client,
        state,
        handle,
    }
}

#[tokio::test]
async fn core_endpoints_and_artifact_preview_work() {
    let d = spawn_full_daemon("core").await;

    let health = d.client.fetch_health().await.unwrap();
    assert_eq!(health.status, "ok");

    let status = d.client.fetch_status().await.unwrap();
    assert!(status.audit_ok);

    let _bots = d.client.fetch_bots().await.unwrap();
    let models = d.client.fetch_models().await.unwrap();
    assert!(models.model_resident.is_none());

    let load_err = d.client.load_model("missing-model").await.unwrap_err();
    assert_eq!(load_err.status, 503);

    let ingest = d
        .client
        .ingest_kb(&d.workspace.join("note.txt").to_string_lossy())
        .await
        .unwrap();
    assert_eq!(ingest.ingested_docs, 1);

    let kb = d.client.fetch_kb_status().await.unwrap();
    assert!(kb.doc_count >= 1);

    let hits = d.client.search_kb("sovereign", 5, None).await.unwrap();
    assert!(!hits.is_empty());

    let verify = d.client.verify_audit().await.unwrap();
    assert!(verify.ok);
    let _events = d.client.fetch_audit(0).await.unwrap();
    let _net = d.client.fetch_netmon().await.unwrap();

    // Artifact bounded preview & download
    let art_path = d.state.artifacts.artifacts_dir().join("long.txt");
    fs::write(&art_path, "0123456789".repeat(20)).unwrap();
    let art = d
        .state
        .artifacts
        .register(
            sovereign_types::Artifact {
                id: "art_preview_01".to_owned(),
                kind: ArtifactKind::Text,
                path: art_path.to_string_lossy().into_owned(),
                sha256: "0000".to_owned(),
                owner_user_id: None,
            },
            Some("art_preview_01".to_owned()),
        )
        .unwrap();
    let arts = d.client.fetch_artifacts().await.unwrap();
    assert!(arts.iter().any(|a| a.id == art.id));
    let preview = d.client.fetch_artifact_preview(&art.id, 16).await.unwrap();
    assert!(preview.truncated);
    assert_eq!(preview.text.len(), 16);
    let dl = d.client.download_artifact(&art.id).await.unwrap();
    assert_eq!(dl.bytes.len(), 200);

    // Approvals (missing returns 404 typed ApiError)
    let _pending = d.client.fetch_approvals().await.unwrap();
    let apr_err = d
        .client
        .decide_approval(
            "apr_missing",
            &ApprovalDecisionRequest {
                allow: false,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(apr_err.is_not_found());

    // Chat sessions empty list + missing 404 + unavailable LLM SSE error
    let sessions = d.client.list_chat_sessions(None, Some("false")).await.unwrap();
    assert!(sessions.sessions.is_empty());
    assert!(d.client.get_chat_session("cs_missing").await.unwrap_err().is_not_found());
    assert!(d
        .client
        .patch_chat_session(
            "cs_missing",
            &ChatSessionPatch {
                title: Some("x".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .is_not_found());
    assert!(d.client.delete_chat_session("cs_missing").await.unwrap_err().is_not_found());

    let (tx, mut rx) = mpsc::unbounded_channel();
    d.client
        .stream_chat_request(
            &ChatStreamRequest {
                bot: "lead".to_owned(),
                message: "hello".to_owned(),
                ..Default::default()
            },
            tx,
        )
        .await;
    let first = rx.recv().await.unwrap();
    assert!(matches!(first, sovereign::daemon_client::core::ChatEvent::Error { .. }));
}

#[tokio::test]
async fn ring_memory_contacts_mail_routines_inbox_work() {
    let d = spawn_full_daemon("ring").await;

    let cfg = d.client.ring_config().await.unwrap();
    assert!(cfg.is_some());

    let _recipes = d.client.ring_list_recipes().await.unwrap();
    let _runs = d.client.ring_list_runs(10, None).await.unwrap();
    assert!(d.client.ring_get_run("rr_missing").await.unwrap_err().is_not_found());
    let _threads = d.client.ring_list_threads(10, None, None).await.unwrap();
    assert!(d
        .client
        .ring_patch_thread(
            "th_missing",
            &PatchThreadRequest {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .is_not_found());
    let _files = d.client.ring_list_files(Some(10), Some(0)).await.unwrap();
    let _undo = d.client.ring_list_undo().await.unwrap();

    // Telemetry
    let _rec = d
        .client
        .ring_record_telemetry(&InsertTelemetryRequest {
            scope_id: "ops".to_owned(),
            source: "cli".to_owned(),
            event_time: None,
            metric_key: "latency_ms".to_owned(),
            metric_val: "42".to_owned(),
            tags: "smoke".to_owned(),
            summary: "test reading".to_owned(),
            raw_json: "{}".to_owned(),
        })
        .await
        .unwrap();
    let t_items = d
        .client
        .ring_query_telemetry(Some("reading"), Some("ops"), None, 10)
        .await
        .unwrap();
    assert_eq!(t_items.len(), 1);

    // Profile CRUD
    let up = d
        .client
        .ring_upsert_profile("preference", "tone", "concise", Some(0.95))
        .await
        .unwrap();
    let prof_id = up["item"]["id"].as_i64().unwrap();
    let profiles = d.client.ring_list_profile().await.unwrap();
    assert!(profiles.iter().any(|p| p["id"] == prof_id));
    let _ = d.client.ring_delete_profile(prof_id).await.unwrap();

    // Memory v1 + v2 CRUD + clear + journal + undo
    let m1 = d
        .client
        .ring_save_memory_v1("fact", "city", "Bengaluru")
        .await
        .unwrap();
    let m1_id = m1["id"].as_i64().unwrap();
    assert!(!d.client.ring_list_memory_v1().await.unwrap().is_empty());
    let _ = d.client.ring_delete_memory_v1(m1_id).await.unwrap();

    let m2 = d
        .client
        .add_memory_v2(&CreateMemoryV2Request {
            target: "coworker".to_owned(),
            bot_id: Some("lead".to_owned()),
            kind: "fact".to_owned(),
            key: "focus".to_owned(),
            value: "terminal parity".to_owned(),
            inclusion: Some("always".to_owned()),
            expires_at: None,
        })
        .await
        .unwrap();
    let m2_id = m2["item"]["id"].as_i64().unwrap();
    let _ = d
        .client
        .patch_memory_v2(
            m2_id,
            &PatchMemoryV2Request {
                value: Some("full terminal parity".to_owned()),
                inclusion: Some("relevant".to_owned()),
            },
        )
        .await
        .unwrap();
    let grouped = d.client.get_memory_v2(Some("lead")).await.unwrap();
    assert!(grouped.is_object());
    let cleared = d
        .client
        .clear_memory_v2("coworker", Some("lead"))
        .await
        .unwrap();
    assert_eq!(cleared["cleared"], 1);
    let journal_id = cleared["journal_id"].as_str().unwrap().to_owned();
    let entries = d.client.list_memory_journal(20).await.unwrap();
    assert!(!entries.is_empty());
    let undone = d.client.undo_memory_journal(&journal_id).await.unwrap();
    assert_eq!(undone["undone"], true);

    // Contacts CRUD
    let c = d
        .client
        .add_contact(&CreateContactRequest {
            name: "Priya".to_owned(),
            email: "priya@example.local".to_owned(),
            role: "ops".to_owned(),
            aliases: Some("p".to_owned()),
        })
        .await
        .unwrap();
    let cid = c["id"].as_i64().unwrap();
    let _ = d
        .client
        .patch_contact(
            cid,
            &PatchContactRequest {
                role: Some("lead".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let contacts = d.client.list_contacts(Some("Priya")).await.unwrap();
    assert_eq!(contacts.len(), 1);
    let _ = d.client.delete_contact(cid).await.unwrap();

    // Mail endpoints
    let _msgs = d
        .client
        .list_mail_messages(Some("inbox"), None, 10)
        .await
        .unwrap();
    let acct = d
        .client
        .upsert_mail_account(
            "local:test",
            &UpsertMailAccountRequest {
                email_address: "tester@example.local".to_owned(),
                display_name: "Tester".to_owned(),
                smtp_username: String::new(),
                enabled: true,
                password: None,
            },
        )
        .await
        .unwrap();
    assert!(acct.is_object());
    assert!(!d.client.list_mail_accounts().await.unwrap().is_empty());
    let _ = d.client.delete_mail_account("local:test").await.unwrap();
    let _peers = d.client.list_mail_peers().await.unwrap();
    assert!(d.client.get_mail_message("msg_missing").await.unwrap_err().is_not_found());

    // Routines CRUD
    let rt = d
        .client
        .create_routine(&CreateRoutineRequest {
            bot_id: "lead".to_owned(),
            title_sentence: "Daily summary".to_owned(),
            trigger_kind: "schedule".to_owned(),
            schedule: "daily 09:00".to_owned(),
            recipe_id: None,
            mode: Some("tell".to_owned()),
            quiet_hours: None,
            missed_policy: None,
            overlap_policy: None,
            run_location: None,
            thread_id: None,
        })
        .await
        .unwrap();
    let rt_id = rt["routine"]["id"].as_str().unwrap().to_owned();
    let _ = d
        .client
        .patch_routine(
            &rt_id,
            &PatchRoutineRequest {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!d.client.list_routines(Some("lead")).await.unwrap().is_empty());
    let _runs = d.client.list_routine_runs(&rt_id, 10).await.unwrap();
    let _ = d.client.delete_routine(&rt_id).await.unwrap();

    // Inbox + Brief
    let inbox = d.client.list_inbox(Some("needs_you"), 20).await.unwrap();
    assert!(inbox["counts"].is_object());
    assert!(d
        .client
        .resolve_inbox_item(
            "ibx_missing",
            &InboxResolveRequest {
                action: "dismiss".to_owned(),
                answer: None,
                edits: None,
            },
        )
        .await
        .unwrap_err()
        .is_not_found());
    let brief = d.client.get_inbox_brief(None).await.unwrap();
    let date = brief["date"].as_str().unwrap().to_owned();
    let _saved = d
        .client
        .save_inbox_brief(&date, &json!([{ "title": "Top", "bullets": [] }]))
        .await
        .unwrap();
}

#[tokio::test]
async fn vault_code_and_dive_sse_replay_work() {
    let d = spawn_full_daemon_opt_llm("vcd", true).await;

    // Vault + Discovery
    let src_dir = d.root.join("vault_src");
    let src = d
        .client
        .create_vault_source(&CreateVaultSourceRequest {
            kind: "folder".to_owned(),
            location: src_dir.to_string_lossy().into_owned(),
            scope: "ops".to_owned(),
            labels: vec!["smoke".to_owned()],
            clearance: Some("internal".to_owned()),
            retention_days: Some(30),
        })
        .await
        .unwrap();
    let sources = d.client.list_vault_sources().await.unwrap();
    assert!(sources.iter().any(|s| s.source_id == src.source_id));
    let disc = d.client.discovery_status().await.unwrap();
    assert!(!disc.confirmed);
    let _baselines = d.client.discovery_baselines(None, None, None).await.unwrap();
    let _tree = d.client.get_vault_tree(None).await.unwrap();
    let _tags = d.client.get_vault_tags(None).await.unwrap();
    let _graph = d.client.get_vault_graph(None).await.unwrap();
    let _cal = d.client.get_vault_calendar("2026-12", None).await.unwrap();
    let _vhits = d.client.search_vault("status", None, 10).await.unwrap();
    let del = d.client.delete_vault_source(&src.source_id).await.unwrap();
    assert!(del.deleted);

    // Code workspace + optimistic sha256 save + conflict 409
    let code_cfg = d.client.code_config().await.unwrap().expect("code enabled");
    assert!(code_cfg.enabled);
    let session = d.client.create_code_session(None).await.unwrap();
    let sessions = d.client.list_code_sessions().await.unwrap();
    assert!(sessions.iter().any(|s| s.session_id == session.session_id));
    let _detail = d.client.get_code_session(&session.session_id).await.unwrap();
    let files = d
        .client
        .list_code_files(&session.session_id, None, Some(2))
        .await
        .unwrap();
    assert!(files.files.iter().any(|f| f == "hello.rs"));
    let search = d
        .client
        .search_code(&session.session_id, "fn main", false)
        .await
        .unwrap();
    assert_eq!(search.matches.len(), 1);
    let read = d
        .client
        .get_code_file(&session.session_id, "hello.rs")
        .await
        .unwrap();
    let saved = d
        .client
        .save_code_file(
            &session.session_id,
            &SaveCodeFileRequest {
                path: "hello.rs".to_owned(),
                content: "fn main() { println!(\"hi\"); }\n".to_owned(),
                base_sha256: Some(read.sha256.clone()),
            },
        )
        .await
        .unwrap();
    assert!(saved.ok);
    let conflict = d
        .client
        .save_code_file(
            &session.session_id,
            &SaveCodeFileRequest {
                path: "hello.rs".to_owned(),
                content: "stale\n".to_owned(),
                base_sha256: Some(read.sha256),
            },
        )
        .await
        .unwrap_err();
    assert!(conflict.is_conflict());
    let (ctx, mut crx) = mpsc::unbounded_channel();
    let _seq = d
        .client
        .stream_code_message(
            &session.session_id,
            &CodeMessageRequest {
                prompt: "noop".to_owned(),
                ..Default::default()
            },
            ctx,
        )
        .await;
    assert!(crx.recv().await.is_some());
    assert!(d
        .client
        .cancel_code_session(&session.session_id)
        .await
        .is_ok());

    // Streaming chat with x-chat-session-id + session CRUD
    let (chat_tx, mut chat_rx) = mpsc::unbounded_channel();
    d.client
        .stream_chat_request(
            &ChatStreamRequest {
                bot: "lead".to_owned(),
                message: "ping".to_owned(),
                ..Default::default()
            },
            chat_tx,
        )
        .await;
    let mut assigned_sid = None;
    let mut saw_done = false;
    while let Ok(ev) = chat_rx.try_recv() {
        match ev {
            sovereign::daemon_client::core::ChatEvent::SessionAssigned { session_id } => {
                assigned_sid = Some(session_id);
            }
            sovereign::daemon_client::core::ChatEvent::Done { .. } => {
                saw_done = true;
            }
            _ => {}
        }
    }
    let sid = assigned_sid.expect("x-chat-session-id header emitted");
    assert!(saw_done, "chat stream finished with Done");
    let listed = d.client.list_chat_sessions(None, Some("false")).await.unwrap();
    assert!(listed.sessions.iter().any(|s| s.id == sid));
    let _got = d.client.get_chat_session(&sid).await.unwrap();
    let patched = d
        .client
        .patch_chat_session(
            &sid,
            &ChatSessionPatch {
                title: Some("Renamed".to_owned()),
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched.title, "Renamed");
    assert!(patched.pinned);
    let deleted = d.client.delete_chat_session(&sid).await.unwrap();
    assert!(deleted.deleted);

    // Dive status, windows, reset, stop 404, and SSE `Last-Event-ID` seq replay
    let dive_status = d.client.dive_status().await.unwrap();
    assert!(!dive_status.dive_available || cfg!(windows));
    let _windows = d.client.list_dive_windows().await.unwrap();
    let _reset = d.client.reset_dive_session().await.unwrap();
    assert!(d
        .client
        .stop_dive_run("dr_missing", Some("test"))
        .await
        .unwrap_err()
        .is_not_found());
    let _start_err = d
        .client
        .create_dive_run(&DiveCreateRunRequest {
            task: "noop".to_owned(),
            mode: "dry_run".to_owned(),
            target_app: None,
            target_hwnd: None,
            source: "cli".to_owned(),
            tts_muted: Some(true),
        })
        .await;

    let seq1 = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_replay".to_owned()),
        state: "working".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 1,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:00Z".to_owned(),
    }));
    let seq2 = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_replay".to_owned()),
        state: "done".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 2,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:01Z".to_owned(),
    }));
    assert!(seq2 > seq1);

    let (dtx, mut drx) = mpsc::unbounded_channel();
    let client_clone = d.client.clone();
    let stream_task = tokio::spawn(async move {
        client_clone
            .stream_dive_events(Some(seq1 as i64), dtx)
            .await
    });
    let replayed = tokio::time::timeout(std::time::Duration::from_secs(5), drx.recv())
        .await
        .expect("replayed event arrives")
        .expect("channel open");
    stream_task.abort();
    match replayed {
        DiveStreamUpdate::Event(ev) => {
            assert_eq!(ev.seq, Some(seq2 as i64));
            assert_eq!(ev.event, "dive_state");
            assert_eq!(ev.data["state"], "done");
        }
        other => panic!("unexpected dive stream event: {other:?}"),
    }

    // Direct decoder sanity check for `id:` frame
    let decoded = sovereign::daemon_client::dive::decode_dive_frame(&SseFrame {
        id: Some(99),
        event: "dive_state".to_owned(),
        data: r#"{"state":"idle"}"#.to_owned(),
    });
    assert!(matches!(decoded, Some(DiveStreamUpdate::Event(ev)) if ev.seq == Some(99)));
    let _ = Path::new("");
}

fn extract_balanced_delimiter(s: &str, open_idx: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut iter = s[open_idx..].char_indices();
    while let Some((off, ch)) = iter.next() {
        if in_str {
            if escape {
                escape = false;
                continue;
            }
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '/' {
            if let Some((_, '/')) = iter.clone().next() {
                // Skip single-line comment.
                for (_, c) in iter.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                continue;
            }
        }
        if ch == '"' {
            in_str = true;
            continue;
        }
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(open_idx + off);
            }
        }
    }
    None
}

fn strip_layer_calls(expr: &str) -> String {
    let mut out = String::with_capacity(expr.len());
    let mut i = 0;
    while i < expr.len() {
        if expr[i..].starts_with(".layer(") {
            let open = i + ".layer".len();
            if let Some(close) = extract_balanced_delimiter(expr, open, '(', ')') {
                i = close + 1;
                continue;
            }
        }
        let ch = expr[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_line_comments(src: &str) -> String {
    src.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_api_path(raw: &str, param_re: &regex::Regex) -> String {
    let no_query = raw.split('?').next().unwrap_or(raw);
    param_re.replace_all(no_query, "{}").into_owned()
}

fn collect_daemon_routes(
    src_dir: &Path,
) -> std::collections::BTreeMap<(String, String), String> {
    let param_re = regex::Regex::new(r"\{[^}]*\}").unwrap();
    let path_re = regex::Regex::new(r#""(/[^"]+)""#).unwrap();
    let verb_re =
        regex::Regex::new(r#"(?:^|[\s.,:])(?:axum::routing::)?(get|post|put|patch|delete)\s*\("#)
            .unwrap();

    // (source_file, prefix_when_nested)
    let sources = [
        ("server.rs", "/api"),
        ("ring_api.rs", "/api/ring"),
        ("vault_api.rs", "/api"),
        ("code_api.rs", "/api"),
        ("dive_api.rs", "/api"),
    ];

    let exclusions: &[(&str, &str)] = &[
        ("GET", "/health"),
        ("POST", "/api/ring/mail/relay"),
        // Alias route mounted in coworker_router alongside /api/ring/threads/{}/files.
        ("GET", "/api/threads/{}/files"),
    ];

    let mut routes = std::collections::BTreeMap::new();
    for (file, prefix) in sources {
        let raw = fs::read_to_string(src_dir.join(file)).unwrap();
        let content = strip_line_comments(&raw);
        let coworker_start = if file == "ring_api.rs" {
            content.find("pub fn coworker_router")
        } else {
            None
        };

        let mut search_from = 0;
        while let Some(rel) = content[search_from..].find(".route(") {
            let route_pos = search_from + rel;
            let open_paren = route_pos + ".route".len();
            let Some(close_paren) = extract_balanced_delimiter(&content, open_paren, '(', ')')
            else {
                panic!("unbalanced .route( in {file} at byte {route_pos}");
            };
            let args = &content[open_paren + 1..close_paren];
            search_from = close_paren + 1;

            let Some(path_cap) = path_re.captures(args) else {
                continue;
            };
            let raw_path = path_cap.get(1).unwrap().as_str();
            let after_path = &args[path_cap.get(0).unwrap().end()..];
            let Some(comma_off) = after_path.find(',') else {
                continue;
            };
            let handler_expr = strip_layer_calls(&after_path[comma_off + 1..]);

            let full = if raw_path.starts_with("/api/") || raw_path == "/health" {
                raw_path.to_owned()
            } else if file == "ring_api.rs" && coworker_start.is_some_and(|s| route_pos >= s) {
                format!("/api{raw_path}")
            } else {
                format!("{prefix}{raw_path}")
            };
            let normalized = normalize_api_path(&full, &param_re);

            let mut verbs = Vec::new();
            for cap in verb_re.captures_iter(&handler_expr) {
                verbs.push(cap.get(1).unwrap().as_str().to_ascii_uppercase());
            }
            assert!(
                !verbs.is_empty(),
                "no HTTP verbs parsed for {file}: .route({args})"
            );
            for verb in verbs {
                if exclusions.contains(&(verb.as_str(), normalized.as_str())) {
                    continue;
                }
                routes.insert((verb, normalized.clone()), file.to_owned());
            }
        }
    }
    routes
}

fn collect_daemon_client_routes(
    client_dir: &Path,
) -> std::collections::BTreeSet<(String, String)> {
    let param_re = regex::Regex::new(r"\{[^}]*\}").unwrap();
    let api_lit_re = regex::Regex::new(r#""(/api/[^"]*)""#).unwrap();
    let helper_verb_re = regex::Regex::new(
        r"self\s*\.\s*(get_json|post_json|post_empty|put_json|patch_json|delete_json)\b",
    )
    .unwrap();
    let explicit_verb_re = regex::Regex::new(
        r"self\s*\.\s*(?:send_json|send_no_content|open_sse|req|stream_req)\s*\(\s*Method::(GET|POST|PUT|PATCH|DELETE)\b",
    )
    .unwrap();
    let fn_re = regex::Regex::new(r"\bpub(?:\([^)]*\))?\s+async\s+fn\s+\w+").unwrap();

    let mut routes = std::collections::BTreeSet::new();
    for entry in fs::read_dir(client_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let raw = fs::read_to_string(&path).unwrap();
        let prod = raw.split("#[cfg(test)]").next().unwrap_or(&raw);
        let code = strip_line_comments(prod);

        let mut impl_search = 0;
        while let Some(rel) = code[impl_search..].find("impl DaemonClient") {
            let impl_pos = impl_search + rel;
            let Some(brace_rel) = code[impl_pos..].find('{') else {
                break;
            };
            let open_brace = impl_pos + brace_rel;
            let Some(close_brace) = extract_balanced_delimiter(&code, open_brace, '{', '}') else {
                panic!("unbalanced impl DaemonClient in {}", path.display());
            };
            let impl_body = &code[open_brace + 1..close_brace];
            impl_search = close_brace + 1;

            for mat in fn_re.find_iter(impl_body) {
                let Some(fn_brace_rel) = impl_body[mat.end()..].find('{') else {
                    continue;
                };
                let fn_open = mat.end() + fn_brace_rel;
                let Some(fn_close) = extract_balanced_delimiter(impl_body, fn_open, '{', '}')
                else {
                    panic!("unbalanced fn body in {}", path.display());
                };
                let body = &impl_body[fn_open + 1..fn_close];

                let mut paths = std::collections::BTreeSet::new();
                for cap in api_lit_re.captures_iter(body) {
                    paths.insert(normalize_api_path(cap.get(1).unwrap().as_str(), &param_re));
                }
                if paths.is_empty() {
                    continue;
                }

                let mut verbs = std::collections::BTreeSet::new();
                for cap in helper_verb_re.captures_iter(body) {
                    let verb = match cap.get(1).unwrap().as_str() {
                        "get_json" => "GET",
                        "post_json" | "post_empty" => "POST",
                        "put_json" => "PUT",
                        "patch_json" => "PATCH",
                        "delete_json" => "DELETE",
                        other => panic!("unhandled helper {other}"),
                    };
                    verbs.insert(verb.to_owned());
                }
                for cap in explicit_verb_re.captures_iter(body) {
                    verbs.insert(cap.get(1).unwrap().as_str().to_owned());
                }
                assert!(
                    !verbs.is_empty(),
                    "daemon_client method in {} references {paths:?} without a recognizable HTTP verb",
                    path.display()
                );
                for verb in verbs {
                    for norm_path in &paths {
                        routes.insert((verb.clone(), norm_path.clone()));
                    }
                }
            }
        }
    }
    routes
}

fn find_missing_verb_routes(
    daemon_routes: &std::collections::BTreeMap<(String, String), String>,
    client_routes: &std::collections::BTreeSet<(String, String)>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for ((verb, path), file) in daemon_routes {
        if !client_routes.contains(&(verb.clone(), path.clone())) {
            let client_verbs: Vec<&str> = client_routes
                .iter()
                .filter(|(_, p)| p == path)
                .map(|(v, _)| v.as_str())
                .collect();
            if client_verbs.is_empty() {
                missing.push(format!("{file}: {verb} {path} (missing route)"));
            } else {
                missing.push(format!(
                    "{file}: {verb} {path} (verb mismatch; client has: {client_verbs:?})"
                ));
            }
        }
    }
    missing
}

#[test]
fn every_daemon_http_route_has_a_daemon_client_method() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let client_dir = src_dir.join("daemon_client");

    let daemon_routes = collect_daemon_routes(&src_dir);
    let client_routes = collect_daemon_client_routes(&client_dir);

    assert!(
        daemon_routes.len() >= 75,
        "expected >=75 (method, path) daemon routes, got {}",
        daemon_routes.len()
    );

    // Self-check: a verb mismatch on an existing path MUST fail `find_missing_verb_routes`.
    let mut probe = std::collections::BTreeMap::new();
    probe.insert(("DELETE".to_owned(), "/api/status".to_owned()), "probe.rs".to_owned());
    let probe_err = find_missing_verb_routes(&probe, &client_routes);
    assert_eq!(probe_err.len(), 1);
    assert!(
        probe_err[0].contains("verb mismatch") && probe_err[0].contains("GET"),
        "expected verb mismatch diagnostic, got {probe_err:?}"
    );
    assert!(!client_routes.contains(&("POST".to_owned(), "/api/status".to_owned())));

    // Self-check: a missing path MUST report `missing route`.
    let mut missing_probe = std::collections::BTreeMap::new();
    missing_probe.insert(
        ("GET".to_owned(), "/api/does-not-exist".to_owned()),
        "probe.rs".to_owned(),
    );
    let missing_probe_err = find_missing_verb_routes(&missing_probe, &client_routes);
    assert_eq!(missing_probe_err.len(), 1);
    assert!(
        missing_probe_err[0].contains("missing route"),
        "expected missing route diagnostic, got {missing_probe_err:?}"
    );

    let missing = find_missing_verb_routes(&daemon_routes, &client_routes);
    assert!(
        missing.is_empty(),
        "daemon (method, path) routes missing from daemon_client:\n{}",
        missing.join("\n")
    );

    // Reverse parity: catch phantom routes or wrong verbs in daemon_client.
    let extra_client: Vec<String> = client_routes
        .iter()
        .filter(|pair| !daemon_routes.contains_key(*pair))
        .map(|(verb, path)| format!("{verb} {path}"))
        .collect();
    assert!(
        extra_client.is_empty(),
        "daemon_client references (method, path) pairs absent from daemon router:\n{}",
        extra_client.join("\n")
    );
}

#[tokio::test]
async fn daemon_client_ignores_http_proxy_for_loopback() {
    let old_http = std::env::var_os("HTTP_PROXY");
    let old_no = std::env::var_os("NO_PROXY");
    std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
    std::env::remove_var("NO_PROXY");

    let d = spawn_full_daemon("noproxy").await;
    let res = d.client.fetch_health().await;

    match old_http {
        Some(v) => std::env::set_var("HTTP_PROXY", v),
        None => std::env::remove_var("HTTP_PROXY"),
    }
    match old_no {
        Some(v) => std::env::set_var("NO_PROXY", v),
        None => std::env::remove_var("NO_PROXY"),
    }
    assert_eq!(res.unwrap().status, "ok");
}

#[tokio::test]
async fn dive_sse_closes_stream_on_broadcast_lag() {
    let d = spawn_full_daemon("divelag").await;
    let first = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_lag".to_owned()),
        state: "working".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 0,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:00Z".to_owned(),
    }));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let client = d.client.clone();
    let sse_task = tokio::spawn(async move {
        client.stream_dive_events(Some(first as i64), tx).await
    });
    // Allow subscriber to attach, then overflow the 128-slot broadcast channel.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    for i in 1..=200 {
        d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
            run_id: Some("dr_lag".to_owned()),
            state: "working".to_owned(),
            mode: "dry_run".to_owned(),
            target_app: Some("testapp".to_owned()),
            turn: i,
            max_turns: 4,
            lease_expires_at: None,
            reason: None,
            ts: "2026-12-25T00:00:01Z".to_owned(),
        }));
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, DiveStreamUpdate::StreamEnded) {
                return true;
            }
        }
        false
    })
    .await
    .expect("stream must close on broadcast lag");
    sse_task.abort();
    assert!(ended, "expected StreamEnded after broadcast lag");
}

#[tokio::test]
async fn strict_email_approval_blocks_admin_bypass_on_post_approval() {
    let d = spawn_full_daemon("strict_apr").await;
    let alice_token = "alice-strict-token-01";
    d.state
        .users
        .add_user(
            &sovereign_kb::vault::NewUser::new(
                "usr_alice",
                "Alice",
                vec!["ops".into()],
                vec!["internal".into()],
                alice_token,
            )
            .unwrap(),
        )
        .unwrap();
    let alice = DaemonClient::new(d.client.base_url(), alice_token).unwrap();

    let strict_rx = d
        .state
        .approvals
        .register_request_for_user(
            sovereign_types::ApprovalRequest {
                id: "apr_strict_email_1".to_owned(),
                tool: "email_send".to_owned(),
                args: json!({
                    "ring": true,
                    "tier": "strict",
                    "preview": { "kind": "email", "to": ["bob@example.local"] }
                }),
                risk: "high".to_owned(),
            },
            Some("usr_alice".to_owned()),
        )
        .unwrap();

    // Admin MUST NOT approve or deny another user's strict email approval.
    let admin_allow = d
        .client
        .decide_approval(
            "apr_strict_email_1",
            &ApprovalDecisionRequest {
                allow: true,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(admin_allow.is_forbidden(), "expected 403, got {admin_allow}");

    let admin_deny = d
        .client
        .decide_approval(
            "apr_strict_email_1",
            &ApprovalDecisionRequest {
                allow: false,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(admin_deny.is_forbidden(), "expected 403, got {admin_deny}");

    // Non-strict approvals keep existing admin-resolvable behavior.
    let _safe_rx = d
        .state
        .approvals
        .register_request_for_user(
            sovereign_types::ApprovalRequest {
                id: "apr_safe_1".to_owned(),
                tool: "list_dir".to_owned(),
                args: json!({ "tier": "safe" }),
                risk: "low".to_owned(),
            },
            Some("usr_alice".to_owned()),
        )
        .unwrap();
    let safe_res = d
        .client
        .decide_approval(
            "apr_safe_1",
            &ApprovalDecisionRequest {
                allow: true,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(safe_res.ok);

    // Owner Alice can resolve her own strict email approval.
    let alice_res = alice
        .decide_approval(
            "apr_strict_email_1",
            &ApprovalDecisionRequest {
                allow: true,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(alice_res.ok);
    assert!(strict_rx.await.unwrap());

    // Also confirm path-segment encoding sends %20 (not +) for ids with spaces.
    let _sp_rx = d
        .state
        .approvals
        .register_request_for_user(
            sovereign_types::ApprovalRequest {
                id: "apr with space".to_owned(),
                tool: "list_dir".to_owned(),
                args: json!({ "tier": "safe" }),
                risk: "low".to_owned(),
            },
            Some("usr_alice".to_owned()),
        )
        .unwrap();
    let sp_res = alice
        .decide_approval(
            "apr with space",
            &ApprovalDecisionRequest {
                allow: true,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(sp_res.ok);
}

#[tokio::test]
async fn health_exposes_stable_instance_id() {
    let d1 = spawn_full_daemon("inst1").await;
    let d2 = spawn_full_daemon("inst2").await;
    let h1a = d1.client.fetch_health().await.unwrap();
    let h1b = d1.client.fetch_health().await.unwrap();
    let h2 = d2.client.fetch_health().await.unwrap();
    let id1a = h1a.instance_id.expect("instance_id required");
    let id1b = h1b.instance_id.expect("instance_id required");
    let id2 = h2.instance_id.expect("instance_id required");
    assert!(!id1a.is_empty());
    assert_eq!(id1a, id1b);
    assert_ne!(id1a, id2);
}

#[tokio::test]
async fn dive_sse_resets_stale_last_event_id_after_restart() {
    let d = spawn_full_daemon("divestale").await;
    let _first = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_boot".to_owned()),
        state: "working".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 1,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:00Z".to_owned(),
    }));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let client = d.client.clone();
    // Simulate a client holding cursor=500 from before daemon restart.
    let sse_task = tokio::spawn(async move {
        client.stream_dive_events(Some(500), tx).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let _second = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_boot".to_owned()),
        state: "working".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 99,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:01Z".to_owned(),
    }));
    let got_live = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(update) = rx.recv().await {
            if let DiveStreamUpdate::Event(ev) = update {
                if ev.data.get("turn").and_then(|v| v.as_u64()) == Some(99) {
                    return true;
                }
            }
        }
        false
    })
    .await
    .expect("stale Last-Event-ID must not drop live events");
    sse_task.abort();
    assert!(got_live);
}

#[tokio::test]
async fn code_stream_message_and_events_emit_turn_completed_without_spurious_end() {
    let d = spawn_full_daemon_opt_llm("codestream", true).await;
    let session = d.client.create_code_session(None).await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _last = d
        .client
        .stream_code_message(
            &session.session_id,
            &CodeMessageRequest {
                prompt: "Say hello".to_owned(),
                model_id: Some("fake-code".to_owned()),
                enable_thinking: false,
            },
            tx,
        )
        .await;
    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }
    assert!(
        updates.iter().any(|u| matches!(
            u,
            sovereign::daemon_client::code::CodeStreamUpdate::Event(ev)
                if ev.event == "code.turn.completed"
        )),
        "expected code.turn.completed in updates: {updates:?}"
    );
    assert!(
        !updates
            .iter()
            .any(|u| matches!(u, sovereign::daemon_client::code::CodeStreamUpdate::StreamEnded)),
        "must not emit spurious StreamEnded after code.turn.completed: {updates:?}"
    );

    // Replay via GET /api/code/sessions/{id}/events?after=0 must deliver stored seqs.
    let (rtx, mut rrx) = mpsc::unbounded_channel();
    let client = d.client.clone();
    let sid = session.session_id.clone();
    let replay_task = tokio::spawn(async move {
        client.stream_code_events(&sid, 0, rtx).await
    });
    let replayed_done = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(u) = rrx.recv().await {
            if let sovereign::daemon_client::code::CodeStreamUpdate::Event(ev) = u {
                if ev.event == "code.turn.completed" {
                    return ev.seq.unwrap_or(0) > 0;
                }
            }
        }
        false
    })
    .await
    .expect("replay stream must yield code.turn.completed");
    replay_task.abort();
    assert!(replayed_done);
}

#[tokio::test]
async fn ring_stream_close_thread_edit_plan_and_steer_routes_work() {
    let d = spawn_full_daemon_opt_llm("ringlive", true).await;
    let started = d
        .client
        .ring_start_run(&sovereign::daemon_client::ring::RingStartRunRequest {
            prompt: "hello".to_owned(),
            attachments: Vec::new(),
            mode: sovereign_agent::ring::RunMode::DryRun,
            auto_approve: sovereign_agent::ring::AutoApprove::None,
            client: "cli".to_owned(),
            thread_id: None,
            model_id: Some("fake-code".to_owned()),
            enable_thinking: false,
            bot_id: None,
        })
        .await
        .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _last_seq = d
        .client
        .ring_stream_events(&started.run_id, None, tx)
        .await;
    let mut saw_any = false;
    while let Ok(u) = rx.try_recv() {
        if let sovereign::daemon_client::ring::RingFrameUpdate::Event(_) = u {
            saw_any = true;
        }
    }
    assert!(saw_any, "expected at least one Ring SSE event");

    // Typed RingPlanEditRequest matches server EditPlanRequest schema (BTreeMap fields).
    let plan_err = d
        .client
        .ring_edit_plan(
            &started.run_id,
            &sovereign::daemon_client::ring::RingPlanEditRequest::default(),
        )
        .await;
    if let Err(err) = plan_err {
        assert!(
            matches!(err.status, 400 | 404 | 409),
            "unexpected plan edit error: {err}"
        );
    }

    // Steer route hits exact handler (either 200 ok or 409/400 on finished run).
    let steer_res = d
        .client
        .ring_steer_run(&started.run_id, "pause", Some("check"))
        .await;
    if let Err(err) = steer_res {
        assert!(
            matches!(err.status, 400 | 404 | 409),
            "unexpected steer error: {err}"
        );
    }

    // Close thread route hits /api/threads/{id}/close and succeeds on the real thread.
    if let Some(tid) = started.thread_id.as_deref() {
        let closed = d.client.ring_close_thread(tid, Some("lead")).await.unwrap();
        assert_eq!(closed["ok"], true);
        assert_eq!(closed["thread_id"], tid);
    } else {
        panic!("expected Ring run to return a thread_id");
    }
}


#[tokio::test]
async fn strict_email_approval_disabled_mail_account_blocks_allow_but_allows_deny() {
    let d = spawn_full_daemon("strict_mail_disabled").await;
    let alice_token = "alice-disabled-mail-01";
    d.state
        .users
        .add_user(
            &sovereign_kb::vault::NewUser::new(
                "usr_alice",
                "Alice",
                vec!["ops".into()],
                vec!["internal".into()],
                alice_token,
            )
            .unwrap(),
        )
        .unwrap();
    d.state
        .ring
        .as_ref()
        .unwrap()
        .store
        .upsert_mail_account("usr_alice", "alice@example.local", "Alice", "", false)
        .unwrap();
    let alice = DaemonClient::new(d.client.base_url(), alice_token).unwrap();

    let rx = d
        .state
        .approvals
        .register_request_for_user(
            sovereign_types::ApprovalRequest {
                id: "apr_disabled_mail_1".to_owned(),
                tool: "email_send".to_owned(),
                args: json!({
                    "ring": true,
                    "tier": "strict",
                    "preview": { "kind": "email", "to": ["bob@example.local"] }
                }),
                risk: "high".to_owned(),
            },
            Some("usr_alice".to_owned()),
        )
        .unwrap();

    let allow_err = alice
        .decide_approval(
            "apr_disabled_mail_1",
            &ApprovalDecisionRequest {
                allow: true,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        allow_err.is_forbidden(),
        "expected 403 for disabled mail account, got {allow_err}"
    );
    assert!(
        allow_err.message.contains("disabled"),
        "expected disabled mail account message, got {allow_err}"
    );

    // Must remain pending (fail closed).
    let pending = alice.fetch_approvals().await.unwrap();
    assert!(pending.iter().any(|p| p.id == "apr_disabled_mail_1"));

    // Owner must still be able to deny their own draft.
    let deny_res = alice
        .decide_approval(
            "apr_disabled_mail_1",
            &ApprovalDecisionRequest {
                allow: false,
                edits: None,
                exclude_ops: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(deny_res.ok);
    assert_eq!(deny_res.decision, "denied");
    assert!(!rx.await.unwrap());
}

#[tokio::test]
async fn sse_supervisor_backs_off_dedupes_emits_gap_and_resets_on_instance_change() {
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let health_calls = Arc::new(AtomicUsize::new(0));
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let seen_last_ids = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));

    let hc = Arc::clone(&health_calls);
    let sc = Arc::clone(&stream_calls);
    let ids = Arc::clone(&seen_last_ids);

    let app = Router::new()
        .route(
            "/api/health",
            get(move || {
                let hc = Arc::clone(&hc);
                async move {
                    let n = hc.fetch_add(1, Ordering::SeqCst);
                    // Calls 0 & 1 share instance inst-1; call 2+ simulate daemon restart (inst-2).
                    let inst = if n < 2 { "inst-1" } else { "inst-2" };
                    axum::Json(json!({
                        "status": "ok",
                        "version": "test",
                        "mode": "loopback",
                        "instance_id": inst
                    }))
                }
            }),
        )
        .route(
            "/api/dive/events",
            get(move |headers: HeaderMap| {
                let sc = Arc::clone(&sc);
                let ids = Arc::clone(&ids);
                async move {
                    let last = headers
                        .get("last-event-id")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    ids.lock().unwrap().push(last);
                    let n = sc.fetch_add(1, Ordering::SeqCst);
                    let body = match n {
                        0 => "id: 1\nevent: dive_state\ndata: {\"turn\":1}\n\n\
                              id: 2\nevent: dive_state\ndata: {\"turn\":2}\n\n",
                        // Reconnect on same instance: duplicate seq=2, skip seq=3, deliver seq=4, then drop.
                        1 => "id: 2\nevent: dive_state\ndata: {\"turn\":2}\n\n\
                              id: 4\nevent: dive_state\ndata: {\"turn\":4}\n\n",
                        // Daemon restarted (inst-2): cursor reset to 0, seq=1 accepted fresh.
                        _ => "id: 1\nevent: dive_state\ndata: {\"turn\":100}\n\n",
                    };
                    (
                        [("content-type", "text/event-stream")],
                        body,
                    )
                        .into_response()
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(40),
        multiplier: 2,
        max_attempts: Some(3),
    };

    let task = tokio::spawn(async move {
        client
            .stream_dive_events_supervised(None, policy, cancel_rx, tx)
            .await
    });

    let mut updates = Vec::new();
    let done = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(u) = rx.recv().await {
            let stop = matches!(
                &u,
                SupervisedUpdate::Event(ev)
                    if ev.data.get("turn").and_then(|v| v.as_u64()) == Some(100)
            );
            updates.push(u);
            if stop {
                let _ = cancel_tx.send(true);
                break;
            }
        }
    })
    .await;
    assert!(done.is_ok(), "supervisor timed out; got {updates:?}");
    let final_cursor = task.await.unwrap();
    srv.abort();

    // Verify Last-Event-ID headers: None -> Some("2") -> None (reset after inst-2!).
    let recorded_ids = seen_last_ids.lock().unwrap().clone();
    assert_eq!(
        recorded_ids,
        vec![None, Some("2".to_owned()), None],
        "expected cursor reset to clear Last-Event-ID after instance change"
    );

    // Duplicate seq=2 must appear only once.
    let turns: Vec<u64> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => ev.data.get("turn").and_then(|v| v.as_u64()),
            _ => None,
        })
        .collect();
    assert_eq!(turns, vec![1, 2, 4, 100]);

    // Visible Gap for missing seq=3 between 2 and 4.
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Gap {
                expected_after: 2,
                received_seq: Some(4),
                missing_count: Some(1),
                ..
            }
        )),
        "expected Gap event for missing seq=3; got {updates:?}"
    );

    // InstanceReset emitted when inst-1 -> inst-2.
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::InstanceReset {
                previous_instance_id,
                current_instance_id,
                previous_last_seq: 4,
            } if previous_instance_id == "inst-1" && current_instance_id == "inst-2"
        )),
        "expected InstanceReset event; got {updates:?}"
    );

    // Reconnecting emitted with backoff delay.
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Reconnecting {
                attempt: 1,
                delay,
                ..
            } if *delay == Duration::from_millis(10)
        )),
        "expected Reconnecting event; got {updates:?}"
    );

    assert_eq!(final_cursor.last_seq, 1);
    assert_eq!(final_cursor.instance_id.as_deref(), Some("inst-2"));
}

#[tokio::test]
async fn sse_supervisor_ring_unsequenced_refetches_run_and_stops_on_fatal_404() {
    use axum::extract::Query;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let stream_calls = Arc::new(AtomicUsize::new(0));
    let get_run_calls = Arc::new(AtomicUsize::new(0));
    let seen_after = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));

    let sc = Arc::clone(&stream_calls);
    let gc = Arc::clone(&get_run_calls);
    let sa = Arc::clone(&seen_after);

    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "version": "test",
                    "mode": "loopback",
                    "instance_id": "ring-inst-1"
                }))
            }),
        )
        .route(
            "/api/ring/runs/{run_id}",
            get(move || {
                let gc = Arc::clone(&gc);
                async move {
                    gc.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({
                        "run": { "run_id": "rr_1", "status": "running" },
                        "last_seq": 1
                    }))
                }
            }),
        )
        .route(
            "/api/ring/runs/{run_id}/events",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let sc = Arc::clone(&sc);
                let sa = Arc::clone(&sa);
                async move {
                    sa.lock().unwrap().push(q.get("after").cloned());
                    let n = sc.fetch_add(1, Ordering::SeqCst);
                    let body = match n {
                        // Sequenced event 1, then unsequenced token (no id:), then thinking (id: 0), then drop.
                        0 => "id: 1\nevent: plan\ndata: {\"step\":1}\n\n\
                              event: token\ndata: {\"text\":\"hel\"}\n\n\
                              id: 0\nevent: thinking\ndata: {\"text\":\"hmm\"}\n\n",
                        // Reconnect replays seq=1 (deduped) and completes with seq=2.
                        _ => "id: 1\nevent: plan\ndata: {\"step\":1}\n\n\
                              id: 2\nevent: done\ndata: {\"status\":\"completed\"}\n\n",
                    };
                    (
                        [("content-type", "text/event-stream")],
                        body,
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/api/ring/runs/missing/events",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "error": "run_not_found: missing" })),
                )
                    .into_response()
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        multiplier: 2,
        max_attempts: Some(3),
    };

    let final_cursor = client
        .ring_stream_events_supervised("rr_1", None, policy.clone(), cancel_rx.clone(), tx)
        .await;
    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }

    assert_eq!(get_run_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen_after.lock().unwrap().clone(),
        vec![None, Some("1".to_owned())]
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Gap {
                expected_after: 1,
                received_seq: None,
                reason,
                ..
            } if reason.contains("unsequenced")
        )),
        "expected visible Gap marker for unsequenced Ring reconnect; got {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Snapshot(v) if v["run"]["run_id"] == "rr_1"
        )),
        "expected GET /api/ring/runs/{{id}} snapshot; got {updates:?}"
    );
    let event_names: Vec<&str> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => Some(ev.event.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(event_names, vec!["plan", "token", "thinking", "done"]);
    assert_eq!(final_cursor.last_seq, 2);
    assert!(matches!(updates.last(), Some(SupervisedUpdate::Closed)));

    // Fatal 404 must stop immediately without retrying.
    let (tx404, mut rx404) = mpsc::unbounded_channel();
    client
        .ring_stream_events_supervised("missing", None, policy, cancel_rx, tx404)
        .await;
    let mut errs = Vec::new();
    while let Ok(u) = rx404.try_recv() {
        errs.push(u);
    }
    assert!(
        matches!(errs.as_slice(), [SupervisedUpdate::Error { code, .. }] if code == "run_not_found"),
        "expected single fatal run_not_found error, got {errs:?}"
    );

    srv.abort();
}

#[tokio::test]
async fn sse_supervisor_dive_real_daemon_replays_and_cancels_cleanly() {
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::time::Duration;

    let d = spawn_full_daemon("dive_sup").await;
    let seq1 = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_sup".to_owned()),
        state: "working".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 1,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:00Z".to_owned(),
    }));
    let seq2 = d.state.dive.api.publish(DiveSseEvent::DiveState(DiveStateEvent {
        run_id: Some("dr_sup".to_owned()),
        state: "done".to_owned(),
        mode: "dry_run".to_owned(),
        target_app: Some("testapp".to_owned()),
        turn: 2,
        max_turns: 4,
        lease_expires_at: None,
        reason: None,
        ts: "2026-12-25T00:00:01Z".to_owned(),
    }));

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let client = d.client.clone();
    let task = tokio::spawn(async move {
        client
            .stream_dive_events_supervised(
                Some(seq1 as i64),
                ReconnectPolicy {
                    initial_delay: Duration::from_millis(10),
                    max_delay: Duration::from_millis(40),
                    multiplier: 2,
                    max_attempts: Some(2),
                },
                cancel_rx,
                tx,
            )
            .await
    });

    let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("replayed event arrived")
        .expect("channel open");
    match ev {
        SupervisedUpdate::Event(e) => {
            assert_eq!(e.seq, Some(seq2 as i64));
            assert_eq!(e.data["turn"], 2);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let _ = cancel_tx.send(true);
    let cursor = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancel must abort idle stream promptly")
        .unwrap();
    assert_eq!(cursor.last_seq, seq2 as i64);
    assert!(cursor.instance_id.as_deref() == Some(d.state.instance_id.as_str()));
}

#[tokio::test]
async fn sse_supervisor_exponential_backoff_exhausts_max_attempts() {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::time::Duration;

    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "version": "test",
                    "mode": "loopback",
                    "instance_id": "flap-1"
                }))
            }),
        )
        .route(
            "/api/dive/events",
            get(|| async {
                (StatusCode::SERVICE_UNAVAILABLE, "temporarily unavailable").into_response()
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    client
        .stream_dive_events_supervised(
            None,
            ReconnectPolicy {
                initial_delay: Duration::from_millis(5),
                max_delay: Duration::from_millis(15),
                multiplier: 2,
                max_attempts: Some(3),
            },
            cancel_rx,
            tx,
        )
        .await;
    srv.abort();

    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }
    let delays: Vec<Duration> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Reconnecting { delay, .. } => Some(*delay),
            _ => None,
        })
        .collect();
    assert_eq!(
        delays,
        vec![
            Duration::from_millis(5),
            Duration::from_millis(10),
            Duration::from_millis(15),
        ]
    );
    assert!(matches!(
        updates.last(),
        Some(SupervisedUpdate::Error { code, .. }) if code == "reconnect_exhausted"
    ));
}


#[tokio::test]
async fn sse_supervisor_code_reconnects_dedupes_and_terminates_on_turn_completed() {
    use axum::extract::Query;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let calls = Arc::new(AtomicUsize::new(0));
    let seen_after = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
    let c = Arc::clone(&calls);
    let sa = Arc::clone(&seen_after);

    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "version": "test",
                    "mode": "loopback",
                    "instance_id": "code-inst-1"
                }))
            }),
        )
        .route(
            "/api/code/sessions/{sid}/events",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let c = Arc::clone(&c);
                let sa = Arc::clone(&sa);
                async move {
                    sa.lock().unwrap().push(q.get("after").cloned());
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    let body = match n {
                        0 => "id: 1\nevent: code.token\ndata: {\"text\":\"hi\"}\n\n",
                        _ => "id: 1\nevent: code.token\ndata: {\"text\":\"hi\"}\n\n\
                              id: 2\nevent: code.turn.completed\ndata: {\"ok\":true}\n\n",
                    };
                    ([("content-type", "text/event-stream")], body).into_response()
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let final_cursor = client
        .stream_code_events_supervised(
            "cs_1",
            0,
            ReconnectPolicy {
                initial_delay: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
                multiplier: 2,
                max_attempts: Some(3),
            },
            cancel_rx,
            tx,
        )
        .await;
    drop(cancel_tx);
    srv.abort();

    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }

    assert_eq!(
        seen_after.lock().unwrap().clone(),
        vec![Some("0".to_owned()), Some("1".to_owned())]
    );
    let events: Vec<&str> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => Some(ev.event.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(events, vec!["code.token", "code.turn.completed"]);
    let reconnect_count = updates
        .iter()
        .filter(|u| matches!(u, SupervisedUpdate::Reconnecting { .. }))
        .count();
    assert_eq!(reconnect_count, 1, "must not reconnect after code.turn.completed: {updates:?}");
    assert_eq!(final_cursor.last_seq, 2);
    assert!(matches!(updates.last(), Some(SupervisedUpdate::Closed)));
}

#[tokio::test]
async fn sse_supervisor_ring_retains_unsequenced_refetch_across_transient_503() {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let stream_calls = Arc::new(AtomicUsize::new(0));
    let get_run_calls = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&stream_calls);
    let gc = Arc::clone(&get_run_calls);

    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "version": "test",
                    "mode": "loopback",
                    "instance_id": "ring-503"
                }))
            }),
        )
        .route(
            "/api/ring/runs/{run_id}",
            get(move || {
                let gc = Arc::clone(&gc);
                async move {
                    let n = gc.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (StatusCode::SERVICE_UNAVAILABLE, "transient").into_response()
                    } else {
                        axum::Json(json!({
                            "run": { "run_id": "rr_503", "status": "running" },
                            "last_seq": 1
                        }))
                        .into_response()
                    }
                }
            }),
        )
        .route(
            "/api/ring/runs/{run_id}/events",
            get(move || {
                let sc = Arc::clone(&sc);
                async move {
                    let n = sc.fetch_add(1, Ordering::SeqCst);
                    let body = match n {
                        0 => "id: 1\nevent: plan\ndata: {\"step\":1}\n\n\
                              event: token\ndata: {\"text\":\"partial\"}\n\n",
                        _ => "id: 2\nevent: done\ndata: {\"status\":\"completed\"}\n\n",
                    };
                    ([("content-type", "text/event-stream")], body).into_response()
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    client
        .ring_stream_events_supervised(
            "rr_503",
            None,
            ReconnectPolicy {
                initial_delay: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
                multiplier: 2,
                max_attempts: Some(4),
            },
            cancel_rx,
            tx,
        )
        .await;
    drop(cancel_tx);
    srv.abort();

    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }

    assert_eq!(get_run_calls.load(Ordering::SeqCst), 2);
    assert!(updates.iter().any(|u| matches!(u, SupervisedUpdate::Gap { expected_after: 1, received_seq: None, .. })));
    assert!(updates.iter().any(|u| matches!(u, SupervisedUpdate::Snapshot(v) if v["run"]["run_id"] == "rr_503")));
    assert!(matches!(updates.last(), Some(SupervisedUpdate::Closed)));
}

#[tokio::test]
async fn sse_supervisor_dropped_cancel_sender_continues_and_honors_backoff() {
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);

    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "version": "test",
                    "mode": "loopback",
                    "instance_id": "drop-cancel-1"
                }))
            }),
        )
        .route(
            "/api/code/sessions/{sid}/events",
            get(move || {
                let c = Arc::clone(&c);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    let body = match n {
                        0 => "id: 1\nevent: code.token\ndata: {\"text\":\"a\"}\n\n",
                        _ => "id: 2\nevent: code.turn.completed\ndata: {\"ok\":true}\n\n",
                    };
                    ([("content-type", "text/event-stream")], body).into_response()
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    // Drop cancel_tx immediately; supervisor must keep streaming and still sleep for backoff.
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    drop(cancel_tx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let started = Instant::now();
    let cursor = tokio::time::timeout(
        Duration::from_secs(3),
        client.stream_code_events_supervised(
            "cs_drop",
            0,
            ReconnectPolicy {
                initial_delay: Duration::from_millis(60),
                max_delay: Duration::from_millis(120),
                multiplier: 2,
                max_attempts: Some(2),
            },
            cancel_rx,
            tx,
        ),
    )
    .await
    .expect("dropped cancel_tx must not hang or busy-spin");
    let elapsed = started.elapsed();
    srv.abort();

    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }
    let events: Vec<&str> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => Some(ev.event.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(events, vec!["code.token", "code.turn.completed"], "got {updates:?}");
    assert_eq!(cursor.last_seq, 2);
    assert!(
        elapsed >= Duration::from_millis(45),
        "expected backoff sleep >=45ms even with dropped cancel_tx, got {elapsed:?}"
    );
}

#[tokio::test]
async fn sse_supervisor_fails_fast_on_non_json_health_response() {
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let health_calls = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&health_calls);
    let app = Router::new().route(
        "/api/health",
        get(move || {
            let hc = Arc::clone(&hc);
            async move {
                hc.fetch_add(1, Ordering::SeqCst);
                ([("content-type", "text/html")], "<html>not json</html>").into_response()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "tok").unwrap();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    client
        .stream_dive_events_supervised(
            None,
            ReconnectPolicy {
                initial_delay: Duration::from_millis(5),
                max_delay: Duration::from_millis(20),
                multiplier: 2,
                max_attempts: Some(3),
            },
            cancel_rx,
            tx,
        )
        .await;
    drop(cancel_tx);
    srv.abort();

    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }
    assert_eq!(health_calls.load(Ordering::SeqCst), 1, "must fail fast on invalid_response: {updates:?}");
    assert!(matches!(
        updates.as_slice(),
        [SupervisedUpdate::Error { code, .. }] if code == "invalid_response"
    ), "got {updates:?}");
}
