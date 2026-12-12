use async_trait::async_trait;
use console::Key;
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{
    build_app_state, build_router, generate_session_token, start_embedded_daemon,
};
use sovereign::services::build_app_services;
use sovereign::tui::client::{
    decode_ring_event, decode_sse_event, encode_query_component, ChatStreamUpdate, DaemonSnapshot,
    RingApprovalPayload, RingConfigInfo, RingStreamEvent, RingStreamUpdate, SseFrameDecoder,
    TuiDaemonClient,
};
use sovereign::tui::render::{
    fit_line, render_frame, visible_width, wrap_plain_text, TerminalCaps,
};
use sovereign::tui::state::{
    sanitize_terminal_text, ApprovalCardState, InputOverlay, SystemLevel, TranscriptEntry,
    TuiAction, TuiState, TuiTab,
};
use sovereign_agent::ring::{AutoApprove, RunMode, Tier};
use sovereign_agent::AgentLlm;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ApprovalRequest, Artifact, ArtifactKind, ChatMessage, ModelRole, ToolCall};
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
            "sovereign_tui_test_{label}_{}_{}",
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

struct ScriptedAgentLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedAgentLlm {
    fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
        }
    }
}

#[async_trait]
impl AgentLlm for ScriptedAgentLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("missing scripted response");
        if !next.content.is_empty() {
            let _ = delta_tx.send(next.content.clone());
        }
        Ok(next)
    }
}

#[test]
fn sse_frame_decoder_handles_fragmented_chunks_and_eof_flush() {
    let mut decoder = SseFrameDecoder::default();
    assert!(decoder.push_chunk(b": keep-alive\n\n").is_empty());

    let p1 = decoder.push_chunk(b"event: token\nda");
    assert!(p1.is_empty());

    let p2 = decoder
        .push_chunk(b"ta: {\"delta\":\"P-12 \"}\r\n\r\nevent: done\ndata: {\"summary\":\"ok\"}");
    assert_eq!(
        p2,
        vec![("token".to_owned(), "{\"delta\":\"P-12 \"}".to_owned())]
    );

    let p3 = decoder.finish();
    assert_eq!(
        p3,
        vec![("done".to_owned(), "{\"summary\":\"ok\"}".to_owned())]
    );

    assert_eq!(
        decode_sse_event("token", "{\"delta\":\"ok\"}"),
        Some(ChatStreamUpdate::Token {
            delta: "ok".to_owned()
        })
    );
    assert_eq!(
        encode_query_component("P-12 vibration & O2"),
        "P-12+vibration+%26+O2"
    );
}

#[test]
fn state_machine_handles_navigation_commands_approvals_and_sanitize() {
    assert_eq!(
        sanitize_terminal_text("ok \x1b[31mRED\x1b[0m\x07\nnext"),
        "ok RED next"
    );

    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", false);
    assert_eq!(state.handle_key(Key::CtrlC), vec![TuiAction::Quit]);
    assert_eq!(state.handle_key(Key::Char('\x03')), vec![TuiAction::Quit]);

    state.handle_key(Key::Tab);
    assert_eq!(state.active_tab, TuiTab::Knowledge);
    state.handle_key(Key::Char('6'));
    assert_eq!(state.active_tab, TuiTab::Monitor);
    state.handle_key(Key::BackTab);
    assert_eq!(state.active_tab, TuiTab::Models);
    state.handle_key(Key::Char('/'));
    assert_eq!(state.active_tab, TuiTab::Chat);
    assert_eq!(state.prompt_input, "/");

    state.prompt_input.clear();
    let actions = state.execute_input_line("/bot analyst");
    assert!(actions.is_empty());
    assert_eq!(state.selected_bot_id, "analyst");

    let actions = state.execute_input_line("/attach notes.md");
    assert!(actions.is_empty());
    assert_eq!(state.attachments, vec!["notes.md".to_owned()]);

    let actions = state.execute_input_line("Summarize P-12 and make an xlsx");
    assert_eq!(
        actions,
        vec![TuiAction::StartChat {
            bot_id: "analyst".to_owned(),
            prompt: "Summarize P-12 and make an xlsx".to_owned(),
            attachments: vec!["notes.md".to_owned()],
        }]
    );
    assert!(state.chat_streaming);

    state.apply_chat_update(ChatStreamUpdate::Token {
        delta: "Checking P-12 ".to_owned(),
    });
    state.apply_chat_update(ChatStreamUpdate::ToolCall(ToolCall {
        id: "tc_1".to_owned(),
        name: "make_xlsx".to_owned(),
        arguments: serde_json::json!({"sheet_name": "P12"}),
    }));
    state.apply_chat_update(ChatStreamUpdate::ApprovalRequired(ApprovalRequest {
        id: "apr_1".to_owned(),
        tool: "make_xlsx".to_owned(),
        args: serde_json::json!({"sheet_name": "P12"}),
        risk: "low".to_owned(),
    }));
    assert_eq!(state.pending_approvals.len(), 1);

    // Ctrl+Y approves top pending approval from anywhere
    let approve_actions = state.handle_key(Key::Char('\x19'));
    assert_eq!(
        approve_actions,
        vec![TuiAction::DecideApproval {
            id: "apr_1".to_owned(),
            allow: true,
        }]
    );

    // Simulate failed approval -> inline card reverts to Pending
    state.mark_approval_decision("apr_1", true, false, "timeout");
    assert_eq!(state.pending_approvals.len(), 1);
    if let Some(TranscriptEntry::Assistant { approvals, .. }) = state.transcript.last() {
        assert_eq!(approvals[0].state, ApprovalCardState::Pending);
    } else {
        panic!("expected assistant transcript entry");
    }

    // Now succeed
    state.mark_approval_decision("apr_1", true, true, "allowed");
    assert!(state.pending_approvals.is_empty());
    if let Some(TranscriptEntry::Assistant { approvals, .. }) = state.transcript.last() {
        assert_eq!(approvals[0].state, ApprovalCardState::Allowed);
    }

    // Error preserves partial tokens already streamed
    state.apply_chat_update(ChatStreamUpdate::Error {
        code: "internal".to_owned(),
        message: "halted".to_owned(),
    });
    assert!(!state.chat_streaming);
    if let Some(TranscriptEntry::Assistant { text, error, .. }) = state.transcript.last() {
        assert!(text.contains("Checking P-12"));
        assert_eq!(error.as_deref(), Some("[internal] halted"));
    }

    // Overlay input dispatch
    state.active_tab = TuiTab::Knowledge;
    state.handle_key(Key::Char('s'));
    assert_eq!(state.overlay, InputOverlay::KbSearch);
    state.overlay_input = "T-07".to_owned();
    assert_eq!(
        state.handle_key(Key::Enter),
        vec![TuiAction::SearchKb {
            query: "T-07".to_owned(),
            limit: 12
        }]
    );
}

#[test]
fn renderer_fits_all_tabs_across_narrow_standard_and_wide_viewports() {
    let mut state = TuiState::new("http://127.0.0.1:7341", false, "doc-writer", false);
    state.api_online = Some(true);
    state.pending_approvals.push(ApprovalRequest {
        id: "apr_42".to_owned(),
        tool: "make_xlsx".to_owned(),
        args: serde_json::json!({"sheet_name": "Findings"}),
        risk: "low".to_owned(),
    });
    state.artifacts.push(Artifact {
        id: "art_xlsx_1".to_owned(),
        kind: ArtifactKind::Xlsx,
        path: "artifacts/p12.xlsx".to_owned(),
        sha256: "0123456789abcdef0123456789abcdef".to_owned(),
        owner_user_id: None,
    });
    state.push_transcript(TranscriptEntry::User {
        bot_id: "doc-writer".to_owned(),
        text: "Build vibration workbook".to_owned(),
    });
    state.push_transcript(TranscriptEntry::Assistant {
        bot_id: "doc-writer".to_owned(),
        text: "Prepared P-12 vibration summary with \u{2014} citation.".to_owned(),
        streaming: false,
        tool_calls: vec![],
        approvals: vec![],
        artifacts: state.artifacts.clone(),
        done_meta: Some("model=qwen2.5-7b-instruct · audit_seq=4".to_owned()),
        error: None,
    });
    state.set_status(SystemLevel::Ok, "Ready for operator review.");

    let caps_variants = [
        TerminalCaps {
            width: 60,
            height: 18,
            color: false,
            unicode: false,
        },
        TerminalCaps {
            width: 100,
            height: 30,
            color: true,
            unicode: true,
        },
        TerminalCaps {
            width: 144,
            height: 40,
            color: true,
            unicode: true,
        },
    ];

    for caps in caps_variants {
        for tab in TuiTab::ALL {
            state.active_tab = tab;
            let frame = render_frame(&mut state, caps);
            let lines: Vec<&str> = frame.split('\n').collect();
            assert_eq!(
                lines.len(),
                caps.height as usize,
                "height mismatch for tab {:?} at {}x{}",
                tab,
                caps.width,
                caps.height
            );
            for (idx, line) in lines.iter().enumerate() {
                let w = visible_width(line);
                assert!(
                    w <= caps.width as usize,
                    "line {idx} exceeded width {} (got {w}) on tab {:?}: {line:?}",
                    caps.width,
                    tab
                );
                if !caps.color {
                    assert!(
                        !line.contains('\x1b'),
                        "unexpected ANSI escape in NO_COLOR mode on tab {:?}",
                        tab
                    );
                }
            }
            if tab != TuiTab::Approvals {
                assert!(
                    frame.contains("APPROVAL PENDING"),
                    "expected global approval alert on tab {:?}",
                    tab
                );
            }
        }
    }

    assert_eq!(
        visible_width(&fit_line("\x1b[92mhello world\x1b[0m", 5, ".")),
        5
    );
    assert!(wrap_plain_text("supercalifragilistic", 6)
        .iter()
        .all(|r| visible_width(r) <= 6));
}

#[tokio::test]
async fn tui_client_drives_live_daemon_chat_approval_artifact_kb_and_audit() {
    let mut tmp = TempDirGuard::new("live_tui_flow");
    let data_dir = tmp.path().join("data");
    let workspace_root = tmp.path().join("workspace");
    let bots_dir = tmp.path().join("bots");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();
    fs::create_dir_all(&bots_dir).unwrap();
    fs::write(
        workspace_root.join("p12_log.txt"),
        "Pump P-12 RMS vibration reached 5.2 mm/s (Warning threshold 4.5 mm/s).",
    )
    .unwrap();
    fs::write(
        bots_dir.join("doc-writer.toml"),
        r#"id = "doc-writer"
name = "Doc Writer"
description = "Creates verified xlsx deliverables"
model_role = "reasoning"
tools = ["kb_search", "make_xlsx"]
system_prompt = "Cite local KB records."
"#,
    )
    .unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nbots_dir = \"./bots\"\n",
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());

    let llm: Arc<dyn AgentLlm> = Arc::new(ScriptedAgentLlm::new(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_1".to_owned(),
                name: "make_xlsx".to_owned(),
                arguments: serde_json::json!({
                    "sheet_name": "P12",
                    "headers": ["Asset", "RMS"],
                    "rows": [["P-12", 5.2]]
                }),
            }],
            model: "mock-reasoning".to_owned(),
            finish_reason: Some("tool_calls".to_owned()),
            usage: None,
        },
        CompletionResponse {
            content: "Created P-12 workbook.".to_owned(),
            tool_calls: Vec::new(),
            model: "mock-reasoning".to_owned(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        },
    ]));

    let services = build_app_services(&cfg, audit, Some(llm)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let app_state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let router = build_router(app_state);
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let base_url = format!("http://{addr}");

    // Bad token sets auth_required
    let mut client = TuiDaemonClient::new(&base_url, "wrong-token").unwrap();
    let mut tui = TuiState::new(&base_url, false, "doc-writer", false);
    tui.apply_snapshot(client.fetch_snapshot(0).await);
    assert_eq!(tui.api_online, Some(true));
    assert!(tui.auth_required);

    // Real token loads bots & status cleanly
    client.set_token(token);
    tui.apply_snapshot(client.fetch_snapshot(0).await);
    assert!(!tui.auth_required);
    assert_eq!(tui.bots.len(), 1);

    // KB ingest & search
    let ingest = client
        .ingest_kb(&workspace_root.join("p12_log.txt").to_string_lossy())
        .await
        .unwrap();
    assert_eq!(ingest.ingested_docs, 1);
    let hits = client.search_kb("P-12 vibration", 5).await.unwrap();
    assert!(!hits.is_empty());

    // Stream SSE chat and resolve approval live
    let (tx, mut rx) = mpsc::unbounded_channel();
    let chat_client = client.clone();
    let chat_handle = tokio::spawn(async move {
        chat_client
            .stream_chat("doc-writer", "Build an xlsx workbook for P-12", &[], tx)
            .await;
    });

    let mut artifact_id = None;
    let mut saw_done = false;
    while let Some(ev) = rx.recv().await {
        if let ChatStreamUpdate::ApprovalRequired(ref req) = ev {
            let decision = client.decide_approval(&req.id, true).await.unwrap();
            assert_eq!(decision, "allowed");
        }
        if let ChatStreamUpdate::Artifact(ref art) = ev {
            artifact_id = Some(art.id.clone());
        }
        if matches!(ev, ChatStreamUpdate::Done { .. }) {
            saw_done = true;
        }
        tui.apply_chat_update(ev);
    }
    chat_handle.await.unwrap();
    assert!(saw_done);
    let art_id = artifact_id.expect("expected xlsx artifact");

    let downloaded = client.download_artifact(&art_id).await.unwrap();
    assert!(downloaded.filename.ends_with(".xlsx"));
    assert!(downloaded.bytes.starts_with(b"PK"));

    let verify = client.verify_audit().await.unwrap();
    assert!(verify.ok);

    tui.apply_snapshot(client.fetch_snapshot(0).await);
    assert!(!tui.approval_history().is_empty());

    server_handle.abort();
}

#[tokio::test]
async fn embedded_daemon_starts_quietly_and_cleans_token_on_shutdown() {
    let mut tmp = TempDirGuard::new("embedded_tui");
    let data_dir = tmp.path().join("data");
    let workspace_root = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let token_path = cfg.token_path();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    let services = build_app_services(&cfg, audit, None).unwrap();

    let daemon = start_embedded_daemon(cfg, Some(0), services).await.unwrap();
    assert!(token_path.is_file());

    let client = TuiDaemonClient::new(&daemon.base_url, &daemon.token).unwrap();
    let health = client.fetch_health().await.unwrap();
    assert_eq!(health.status, "ok");
    let status = client.fetch_status().await.unwrap();
    assert!(status.audit_ok);

    daemon.shutdown().await;
    assert!(!token_path.exists());
}

#[test]
fn tui_cli_help_and_non_tty_fail_closed() {
    let bin = env!("CARGO_BIN_EXE_sovereign");
    let help = std::process::Command::new(bin)
        .args(["tui", "--help"])
        .output()
        .expect("run sovereign tui --help");
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--connect-only"));
    assert!(stdout.contains("--bot"));
    assert!(stdout.contains("--yes"));

    let tmp = TempDirGuard::new("non_tty_tui");
    let ws = tmp.path().join("workspace");
    let data = tmp.path().join("data");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&data).unwrap();
    let cfg = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();

    let out = std::process::Command::new(bin)
        .args([
            "--config",
            &cfg.to_string_lossy(),
            "--data-dir",
            &data.to_string_lossy(),
            "tui",
            "--connect-only",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("run sovereign tui without TTY");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("interactive terminal (TTY)"),
        "unexpected stderr: {stderr}"
    );
}

fn ring_snapshot(enabled: bool) -> DaemonSnapshot {
    DaemonSnapshot {
        health: Err("offline".to_owned()),
        status: Err("offline".to_owned()),
        bots: Ok(Vec::new()),
        models: Err("offline".to_owned()),
        kb_status: Err("offline".to_owned()),
        approvals: Ok(Vec::new()),
        artifacts: Ok(Vec::new()),
        netmon: Err("offline".to_owned()),
        audit_events: Ok(Vec::new()),
        ring_config: Ok(if enabled {
            Some(RingConfigInfo {
                enabled: true,
                mode: "ring".to_owned(),
                hotkey: "Ctrl+Space".to_owned(),
                user: "amit".to_owned(),
            })
        } else {
            None
        }),
        ring_undo: Ok(Vec::new()),
    }
}

fn sample_ring_approval(id: &str, tool: &str, tier: Tier) -> RingApprovalPayload {
    RingApprovalPayload {
        run_id: "ring_test_1".to_owned(),
        id: id.to_owned(),
        step_id: "step_1".to_owned(),
        tool: tool.to_owned(),
        args: serde_json::json!({}),
        risk: if tier == Tier::Strict {
            "strict".to_owned()
        } else {
            "confirm".to_owned()
        },
        effect: "external".to_owned(),
        tier,
        summary: format!("approve {tool}"),
        taint: Vec::new(),
        preview: serde_json::json!({"kind": "step"}),
        expires_at: String::new(),
    }
}

#[test]
fn tui_ring_strict_approval_ignores_ctrl_y() {
    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", false);
    state.apply_snapshot(ring_snapshot(true));
    state.active_tab = TuiTab::Ring;

    let actions = state.apply_ring_update(RingStreamUpdate::Event(
        RingStreamEvent::ApprovalRequired(Box::new(sample_ring_approval(
            "apr_strict_1",
            "email_send",
            Tier::Strict,
        ))),
    ));
    assert!(actions.is_empty());
    assert!(state.ring.pending_approval.is_some());
    assert_eq!(state.status_message, "type /send to send this email");

    // Ctrl+Y must never approve a strict email_send request from Ring or any other tab.
    let ctrl_y = state.handle_key(Key::Char('\x19'));
    assert!(ctrl_y.is_empty());
    assert_eq!(state.status_message, "type /send to send this email");

    state.active_tab = TuiTab::Approvals;
    assert!(state.handle_key(Key::Char('y')).is_empty());
    assert!(state.handle_key(Key::Enter).is_empty());
    assert!(state.execute_input_line("/allow apr_strict_1").is_empty());
    assert!(state.ring.pending_approval.is_some());
    assert_eq!(state.pending_approvals.len(), 1);
}

#[test]
fn tui_ring_send_command_allows_strict_approval() {
    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", false);
    state.apply_snapshot(ring_snapshot(true));
    state.apply_ring_update(RingStreamUpdate::Event(RingStreamEvent::ApprovalRequired(
        Box::new(sample_ring_approval(
            "apr_strict_send",
            "email_send",
            Tier::Strict,
        )),
    )));

    // /send outside the Ring tab is rejected.
    state.active_tab = TuiTab::Chat;
    assert!(state.execute_input_line("/send").is_empty());

    // /send typed inside the Ring tab submits Allow for the pending strict email.
    state.active_tab = TuiTab::Ring;
    let actions = state.execute_input_line("/send");
    assert_eq!(
        actions,
        vec![TuiAction::DecideApproval {
            id: "apr_strict_send".to_owned(),
            allow: true,
        }]
    );
}

#[test]
fn tui_yes_flag_does_not_allow_ring_confirm_tier() {
    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", true);
    state.apply_snapshot(ring_snapshot(true));

    // Rule 2: --yes on Ring uses AutoApprove::Safe, never All.
    let start_actions = state.execute_input_line("/ring Organize downloads");
    assert_eq!(
        start_actions,
        vec![TuiAction::StartRingRun {
            prompt: "Organize downloads".to_owned(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::Safe,
        }]
    );

    // Safe tier still auto-approves cleanly under --yes.
    let safe_actions =
        state.apply_ring_update(RingStreamUpdate::Event(RingStreamEvent::ApprovalRequired(
            Box::new(sample_ring_approval("apr_safe_1", "read_files", Tier::Safe)),
        )));
    assert_eq!(
        safe_actions,
        vec![TuiAction::DecideApproval {
            id: "apr_safe_1".to_owned(),
            allow: true,
        }]
    );

    // Confirm tier must NOT auto-approve under --yes.
    let confirm_actions = state.apply_ring_update(RingStreamUpdate::Event(
        RingStreamEvent::ApprovalRequired(Box::new(sample_ring_approval(
            "apr_confirm_1",
            "move_files",
            Tier::Confirm,
        ))),
    ));
    assert!(confirm_actions.is_empty());
    assert_eq!(
        state.ring.pending_approval.as_ref().map(|p| p.id.as_str()),
        Some("apr_confirm_1")
    );

    // Strict tier must NOT auto-approve under --yes either.
    let strict_actions = state.apply_ring_update(RingStreamUpdate::Event(
        RingStreamEvent::ApprovalRequired(Box::new(sample_ring_approval(
            "apr_strict_2",
            "email_send",
            Tier::Strict,
        ))),
    ));
    assert!(strict_actions.is_empty());
    assert_eq!(state.status_message, "type /send to send this email");
}

#[test]
fn tui_ring_tab_hidden_when_ring_disabled() {
    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", false);
    state.apply_snapshot(ring_snapshot(false));

    assert_eq!(state.visible_tabs().len(), 7);
    assert!(!state.visible_tabs().contains(&TuiTab::Ring));

    state.active_tab = TuiTab::Approvals;
    state.handle_key(Key::Char('8'));
    assert_eq!(state.active_tab, TuiTab::Approvals);

    let frame = render_frame(&mut state, TerminalCaps::detect(120, 36, false));
    assert!(!frame.contains("[8] Ring"));
    assert!(!frame.contains("8:Ring"));

    // Enabling Ring via snapshot reveals tab 8 and lets key '8' select it.
    state.apply_snapshot(ring_snapshot(true));
    assert_eq!(state.visible_tabs().len(), 8);
    assert!(state.visible_tabs().contains(&TuiTab::Ring));
    state.handle_key(Key::Char('8'));
    assert_eq!(state.active_tab, TuiTab::Ring);
}

#[test]
fn decode_ring_event_parses_every_contract_event() {
    let cases = [
        (
            "run_started",
            r#"{"run_id":"r1","user":"amit","client":"tui","prompt":"hi","mode":"run","ts":"2026-01-01T00:00:00Z"}"#,
        ),
        (
            "route",
            r#"{"run_id":"r1","kind":"recipe","recipes":["file_organize"],"family":"files"}"#,
        ),
        (
            "plan",
            r#"{"run_id":"r1","plan":{"plan_id":"p1","run_id":"r1","revision":1,"source":"recipe","goal":"g","steps":[],"pins":{}}}"#,
        ),
        (
            "step_started",
            r#"{"run_id":"r1","step_id":"s1","tool":"move_files","title":"Move","agent_path":["lead"],"attempt":1}"#,
        ),
        ("token", r#"{"run_id":"r1","delta":"ok","step_id":"s1"}"#),
        (
            "tool_call",
            r#"{"run_id":"r1","id":"tc1","name":"search_files","arguments":{},"step_id":"s1"}"#,
        ),
        (
            "step_result",
            r#"{"run_id":"r1","step_id":"s1","status":"done","summary":"ok","output_preview":{},"artifacts":[],"taint_added":[],"duration_ms":12,"error":null}"#,
        ),
        ("checkpoint", r#"{"run_id":"r1","step_id":"s1","seq":3}"#),
        (
            "delegation",
            r#"{"run_id":"r1","delegation_id":"d1","parent_step_id":"s1","agent_path":["lead","engineer"],"bot_id":"engineer","task":"check","status":"completed","depth":1,"tokens_used":42}"#,
        ),
        (
            "approval_required",
            r#"{"run_id":"r1","id":"a1","step_id":"s1","tool":"move_files","args":{},"risk":"confirm","effect":"local_write","tier":"confirm","summary":"move 3 files","taint":[],"preview":{"kind":"step"},"expires_at":""}"#,
        ),
        (
            "approval_resolved",
            r#"{"run_id":"r1","id":"a1","decision":"allow","by":"user"}"#,
        ),
        (
            "artifact",
            r#"{"run_id":"r1","id":"art1","kind":"docx","path":"docs/out.docx","sha256":"abc","step_id":"s1"}"#,
        ),
        (
            "verifier",
            r#"{"run_id":"r1","step_id":"s1","ok":true,"unsupported":[]}"#,
        ),
        (
            "undo_available",
            r#"{"run_id":"r1","journal_id":"j1","kind":"file_ops","label":"move 3 files","op_count":3,"expires_at":""}"#,
        ),
        (
            "notify",
            r#"{"run_id":"r1","title":"Ready","body":"Done","level":"success"}"#,
        ),
        (
            "done",
            r#"{"run_id":"r1","status":"completed","summary":"All done","model_used":"qwen3","audit_seq":5,"remaining":[],"undo":["j1"],"duration_ms":100,"model_calls":2}"#,
        ),
        (
            "error",
            r#"{"run_id":"r1","code":"failed","message":"boom"}"#,
        ),
    ];

    for (ev, data) in cases {
        assert!(
            decode_ring_event(ev, data).is_some(),
            "expected decode_ring_event to parse contract event '{ev}'"
        );
    }
    assert!(decode_ring_event("unknown_event", "{}").is_none());
}

#[test]
fn tui_slash_ring_starts_run_and_switches_tab() {
    let mut state = TuiState::new("http://127.0.0.1:7341", true, "lead", false);
    state.apply_snapshot(ring_snapshot(true));
    state.active_tab = TuiTab::Knowledge;

    let cmd = "/ring Organize downloads";
    for ch in cmd.chars() {
        state.handle_key(Key::Char(ch));
    }
    assert_eq!(state.active_tab, TuiTab::Chat);

    let actions = state.handle_key(Key::Enter);
    assert_eq!(state.active_tab, TuiTab::Ring);
    assert_eq!(
        actions,
        vec![TuiAction::StartRingRun {
            prompt: "Organize downloads".to_owned(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
        }]
    );
    assert!(state.ring.running);
}
