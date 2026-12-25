//! Tests for `sovereign::core_cli`: clap parsing, strict approval fail-closed
//! enforcement, terminal sanitization, versioned JSON envelopes, prefs atomic
//! updates, and mock axum integration tests for Core & Ops commands.

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use serde_json::{json, Value};
use sovereign::bots::BotPublic;
use sovereign::cli_output::{CliExit, JsonErrorEnvelope, TerminalCapabilities};
use sovereign::config::SovereignConfig;
use sovereign::core_cli::{
    decide_approval_checked, format_approvals_human, format_artifact_preview_human,
    format_artifacts_human, format_bots_human, format_kb_search_human, format_models_human,
    format_netmon_human, format_prefs_human, format_session_detail_human,
    format_sessions_list_human, run_prefs_cli, ApprovalOutcome, ApprovalsAction, ApprovalsCliArgs,
    ArtifactsAction, ArtifactsCliArgs, BotsAction, BotsCliArgs, CommonCliArgs, JsonOkEnvelope,
    KbAction, KbCliArgs, ModelsAction, ModelsCliArgs, NetmonCliArgs, PrefsAction, PrefsCliArgs,
    SessionsAction, SessionsCliArgs,
};
use sovereign::daemon_client::core::{ArtifactPreview, ModelsInfo, NetmonInfo};
use sovereign::daemon_client::DaemonClient;
use sovereign::server::{ChatSessionDetail, ChatSessionSummary, PersistedChatMessage};
use sovereign::terminal_prefs::{TerminalDensity, TerminalPrefs, TerminalTheme};
use sovereign_llm::ConfiguredModelInfo;
use sovereign_types::{
    ApprovalRequest, Artifact, ArtifactKind, KbHit, ModelRole, NetStatus, SocketObservation,
};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct TempEnv {
    root: PathBuf,
    cfg: SovereignConfig,
}

impl TempEnv {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "sovereign-core-cli-{label}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let data_dir = root.join("data");
        let workspace = root.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let cfg_path = root.join("sovereign.toml");
        let cfg_toml = format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"{}\"\nworkspace_root = \"{}\"\n",
            data_dir.to_string_lossy().replace('\\', "/"),
            workspace.to_string_lossy().replace('\\', "/"),
        );
        fs::write(&cfg_path, cfg_toml).unwrap();
        let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
        Self { root, cfg }
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct MockServer {
    url: String,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn spawn(app: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}"),
            handle,
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn ascii_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty: false,
        stdout_tty: false,
        stderr_tty: false,
        color: false,
        unicode: false,
    }
}

fn assert_clean_ascii(rendered: &str) {
    assert!(!rendered.contains('\x1b'), "ESC leaked: {rendered:?}");
    assert!(!rendered.contains('\u{009B}'), "C1 CSI leaked: {rendered:?}");
    assert!(!rendered.contains('\x07'), "BEL leaked: {rendered:?}");
    assert!(!rendered.contains('\u{202E}'), "RLO bidi leaked: {rendered:?}");
    assert!(!rendered.contains('\u{061C}'), "ALM bidi leaked: {rendered:?}");
    assert!(
        !rendered.contains("spoof-title"),
        "OSC title payload leaked: {rendered:?}"
    );
    assert!(
        !rendered.contains("evil.invalid"),
        "OSC link payload leaked: {rendered:?}"
    );
    assert!(rendered.is_ascii(), "non-ASCII leaked: {rendered:?}");
}

// ============================================================================
// Clap parsing across all 8 CLI structs
// ============================================================================

#[test]
fn clap_parses_all_core_cli_commands() {
    #[derive(Parser)]
    struct ModelsWrap {
        #[command(flatten)]
        args: ModelsCliArgs,
    }
    let m = ModelsWrap::try_parse_from(["models", "load", "qwen-7b", "--json", "--port", "7341"])
        .unwrap();
    assert!(m.args.common.json);
    assert_eq!(m.args.common.port, Some(7341));
    assert!(matches!(m.args.action, ModelsAction::Load { id } if id == "qwen-7b"));

    #[derive(Parser)]
    struct KbWrap {
        #[command(flatten)]
        args: KbCliArgs,
    }
    let k = KbWrap::try_parse_from([
        "kb",
        "search",
        "safety checklist",
        "--limit",
        "5",
        "--ascii",
        "--no-color",
    ])
    .unwrap();
    assert!(k.args.common.ascii);
    assert!(k.args.common.no_color);
    assert!(
        matches!(k.args.action, KbAction::Search { query, limit, .. } if query == "safety checklist" && limit == 5)
    );

    #[derive(Parser)]
    struct ApprovalsWrap {
        #[command(flatten)]
        args: ApprovalsCliArgs,
    }
    let a = ApprovalsWrap::try_parse_from(["approvals", "decide", "ap-1", "--allow"]).unwrap();
    assert!(matches!(
        a.args.action,
        ApprovalsAction::Decide { id, allow: true, deny: false } if id == "ap-1"
    ));
    assert!(ApprovalsWrap::try_parse_from(["approvals", "decide", "ap-1", "--allow", "--deny"]).is_err());

    #[derive(Parser)]
    struct ArtifactsWrap {
        #[command(flatten)]
        args: ArtifactsCliArgs,
    }
    let ar = ArtifactsWrap::try_parse_from([
        "artifacts",
        "download",
        "art-9",
        "--out",
        "/tmp/report.xlsx",
    ])
    .unwrap();
    assert!(matches!(
        ar.args.action,
        ArtifactsAction::Download { id, out } if id == "art-9" && out.as_os_str() == "/tmp/report.xlsx"
    ));

    #[derive(Parser)]
    struct NetmonWrap {
        #[command(flatten)]
        args: NetmonCliArgs,
    }
    let nm = NetmonWrap::try_parse_from(["netmon", "--json", "--connect-only"]).unwrap();
    assert!(nm.args.common.json);
    assert!(nm.args.common.connect_only);

    #[derive(Parser)]
    struct SessionsWrap {
        #[command(flatten)]
        args: SessionsCliArgs,
    }
    let s = SessionsWrap::try_parse_from(["sessions", "patch", "s-1", "--title", "Renamed"]).unwrap();
    assert!(matches!(
        s.args.action,
        SessionsAction::Patch { id, title: Some(t), .. } if id == "s-1" && t == "Renamed"
    ));
    let sl = SessionsWrap::try_parse_from(["sessions", "list", "--limit", "15"]).unwrap();
    assert!(matches!(sl.args.action, SessionsAction::List { limit: 15, .. }));

    #[derive(Parser)]
    struct PrefsWrap {
        #[command(flatten)]
        args: PrefsCliArgs,
    }
    let p = PrefsWrap::try_parse_from(["prefs", "set", "theme", "slate"]).unwrap();
    assert!(matches!(
        p.args.action,
        PrefsAction::Set { key, value } if key == "theme" && value == "slate"
    ));

    #[derive(Parser)]
    struct BotsWrap {
        #[command(flatten)]
        args: BotsCliArgs,
    }
    let b = BotsWrap::try_parse_from([
        "bots",
        "list",
        "--url",
        "http://127.0.0.1:7341",
        "--token",
        "tok",
    ])
    .unwrap();
    assert!(matches!(b.args.action, BotsAction::List));
    assert_eq!(b.args.common.url.as_deref(), Some("http://127.0.0.1:7341"));
    assert_eq!(b.args.common.token.as_deref(), Some("tok"));
}

// ============================================================================
// Strict approval safety tests (fail closed exit 3, zero POSTs when blocked)
// ============================================================================

async fn spawn_approvals_mock(pending: Vec<ApprovalRequest>) -> (MockServer, Arc<AtomicUsize>) {
    let posts = Arc::new(AtomicUsize::new(0));
    let posts_handler = Arc::clone(&posts);
    let pending_json = json!({ "pending": pending });
    let app = Router::new()
        .route(
            "/api/approvals",
            get(move || async move { Json(pending_json.clone()) }),
        )
        .route(
            "/api/approvals/{id}",
            post(move |axum::extract::Path(id): axum::extract::Path<String>, Json(body): Json<Value>| {
                let posts = Arc::clone(&posts_handler);
                async move {
                    posts.fetch_add(1, Ordering::SeqCst);
                    let decision = if body["allow"].as_bool() == Some(true) {
                        "allowed"
                    } else {
                        "denied"
                    };
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "id": id, "decision": decision })),
                    )
                        .into_response()
                }
            }),
        );
    (MockServer::spawn(app).await, posts)
}

#[tokio::test]
async fn strict_approvals_fail_closed_without_tty() {
    let strict_cases = vec![
        ApprovalRequest {
            id: "ap-email".to_owned(),
            tool: "email_send".to_owned(),
            args: json!({ "to": "ops@example.local" }),
            risk: "high".to_owned(),
        },
        ApprovalRequest {
            id: "ap-tier".to_owned(),
            tool: "shell_exec".to_owned(),
            args: json!({ "tier": "strict" }),
            risk: "high".to_owned(),
        },
        ApprovalRequest {
            id: "ap-preview".to_owned(),
            tool: "ring_action".to_owned(),
            args: json!({ "preview": { "kind": "email" } }),
            risk: "high".to_owned(),
        },
    ];
    let ids: Vec<String> = strict_cases.iter().map(|r| r.id.clone()).collect();
    let (srv, posts) = spawn_approvals_mock(strict_cases).await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();

    for id in ids {
        let outcome = decide_approval_checked(&client, &id, true, false, |_| {
            panic!("prompt must never be called without TTY")
        })
        .await;
        assert!(
            matches!(outcome, ApprovalOutcome::Denied { ref code, .. } if code == "strict_approval_requires_tty"),
            "expected fail-closed Denied for {id}, got {outcome:?}"
        );
    }
    assert_eq!(posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn strict_approval_with_tty_requires_exact_send() {
    let req = ApprovalRequest {
        id: "ap-mail".to_owned(),
        tool: "email_send".to_owned(),
        args: json!({ "to": "a@example.local" }),
        risk: "high".to_owned(),
    };
    let (srv, posts) = spawn_approvals_mock(vec![req]).await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();

    for bad in [Some("yes"), Some("y"), Some("SEND"), Some(""), None] {
        let outcome =
            decide_approval_checked(&client, "ap-mail", true, true, |_| bad.map(str::to_owned))
                .await;
        assert!(
            matches!(outcome, ApprovalOutcome::Denied { ref code, .. } if code == "approval_denied"),
            "expected Denied for {bad:?}, got {outcome:?}"
        );
    }
    assert_eq!(posts.load(Ordering::SeqCst), 0);

    let ok = decide_approval_checked(&client, "ap-mail", true, true, |_| Some("send\n".to_owned()))
        .await;
    assert!(matches!(ok, ApprovalOutcome::Decided(ref r) if r.ok && r.decision == "allowed"));
    assert_eq!(posts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn strict_deny_nonstrict_allow_and_missing_id() {
    let (srv, posts) = spawn_approvals_mock(vec![
        ApprovalRequest {
            id: "ap-mail".to_owned(),
            tool: "email_send".to_owned(),
            args: json!({ "to": "a@example.local" }),
            risk: "high".to_owned(),
        },
        ApprovalRequest {
            id: "ap-safe".to_owned(),
            tool: "file_write".to_owned(),
            args: json!({ "path": "notes.txt" }),
            risk: "low".to_owned(),
        },
    ])
    .await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();

    let missing = decide_approval_checked(&client, "ap-missing", true, false, |_| None).await;
    assert!(
        matches!(missing, ApprovalOutcome::Error { exit: CliExit::Failed, ref code, .. } if code == "approval_not_found")
    );
    assert_eq!(posts.load(Ordering::SeqCst), 0);

    let deny = decide_approval_checked(&client, "ap-mail", false, false, |_| None).await;
    assert!(matches!(deny, ApprovalOutcome::Decided(ref r) if r.decision == "denied"));
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    let allow_safe = decide_approval_checked(&client, "ap-safe", true, false, |_| None).await;
    assert!(matches!(allow_safe, ApprovalOutcome::Decided(ref r) if r.decision == "allowed"));
    assert_eq!(posts.load(Ordering::SeqCst), 2);
}

// ============================================================================
// Sanitization tests across formatters
// ============================================================================

#[test]
fn human_formatters_sanitize_escape_and_bidi_sequences() {
    let evil = "\x1b[31mRED\x1b[0m\u{009B}2J\x1b]0;spoof-title\x07\x1b]8;;https://evil.invalid\x07link\x1b]8;;\x07\u{202E}txt.exe\u{061C}";
    let caps = ascii_caps();

    let models = ModelsInfo {
        models: vec![ConfiguredModelInfo {
            id: format!("m-{evil}"),
            role: ModelRole::Code,
            has_mmproj: false,
            resident: true,
            size_bytes: Some(1_073_741_824),
            supports_thinking: false,
            available: false,
            missing_reason: Some(format!("missing-{evil}")),
        }],
        model_resident: Some(format!("res-{evil}")),
        model_role: Some(ModelRole::Code),
        gpu_queue_depth: 1,
        vram_used_mb: Some(2048),
        vram_total_mb: Some(8192),
    };
    assert_clean_ascii(&format_models_human(&models, &caps));

    let hits = vec![KbHit {
        doc_id: "d1".to_owned(),
        chunk_id: "c1".to_owned(),
        text: format!("line1\nline2-{evil}"),
        score: 0.91,
        source_path: format!("doc-{evil}"),
        page: Some(2),
        requires_review: true,
    }];
    assert_clean_ascii(&format_kb_search_human(&format!("q-{evil}"), &hits, &caps));

    let approvals = vec![ApprovalRequest {
        id: format!("ap-{evil}"),
        tool: format!("t-{evil}"),
        args: json!({ "note": evil, "token": "secret-val" }),
        risk: format!("high-{evil}"),
    }];
    let ap_rendered = format_approvals_human(&approvals, &caps);
    assert_clean_ascii(&ap_rendered);

    let artifacts = vec![Artifact {
        id: format!("art-{evil}"),
        kind: ArtifactKind::Text,
        path: format!("out-{evil}"),
        sha256: format!("abc123-{evil}"),
        owner_user_id: None,
    }];
    assert_clean_ascii(&format_artifacts_human(&artifacts, &caps));

    let preview = ArtifactPreview {
        text: format!("hello\n{evil}"),
        truncated: true,
    };
    assert_clean_ascii(&format_artifact_preview_human(&format!("art-{evil}"), &preview, &caps));

    let netmon = NetmonInfo {
        root_pid: 100,
        net_status: NetStatus::MonitorError(format!("err-{evil}")),
        observations: vec![SocketObservation {
            pid: 100,
            protocol: format!("tcp-{evil}"),
            local_addr: format!("127.0.0.1:1-{evil}"),
            remote_addr: format!("8.8.8.8:443-{evil}"),
        }],
    };
    assert_clean_ascii(&format_netmon_human(&netmon, &caps));

    let summaries = vec![ChatSessionSummary {
        id: format!("s-{evil}"),
        owner_user_id: "usr_1".to_owned(),
        bot_id: format!("lead-{evil}"),
        title: format!("title-{evil}"),
        pinned: true,
        archived: false,
        created_at: "2026-12-25T00:00:00Z".to_owned(),
        updated_at: "2026-12-25T00:00:00Z".to_owned(),
        message_count: 1,
    }];
    assert_clean_ascii(&format_sessions_list_human(&summaries, 1, true, &caps));

    let detail = ChatSessionDetail {
        id: format!("s-{evil}"),
        owner_user_id: "usr_1".to_owned(),
        bot_id: "lead".to_owned(),
        title: format!("title-{evil}"),
        pinned: false,
        archived: false,
        created_at: "2026-12-25T00:00:00Z".to_owned(),
        updated_at: "2026-12-25T00:00:00Z".to_owned(),
        messages: vec![PersistedChatMessage {
            id: "m1".to_owned(),
            sender: format!("user-{evil}"),
            bot_id: "lead".to_owned(),
            text: format!("msg\n{evil}"),
            thinking: None,
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            artifacts: Vec::new(),
            meta: None,
            created_at: "2026-12-25T00:00:00Z".to_owned(),
        }],
    };
    assert_clean_ascii(&format_session_detail_human(&detail, &caps));

    let bots = vec![BotPublic {
        id: format!("b-{evil}"),
        name: format!("name-{evil}"),
        description: format!("desc-{evil}"),
        model_role: ModelRole::Reasoning,
        tools: vec!["kb_search".to_owned()],
        ring_tools: Vec::new(),
        role_template: "lead".to_owned(),
        persona: String::new(),
        avatar_color: String::new(),
        avatar_glyph: String::new(),
        greeting: String::new(),
    }];
    assert_clean_ascii(&format_bots_human(&bots, &caps));
}

// ============================================================================
// Versioned JSON envelope tests
// ============================================================================

#[test]
fn json_envelopes_are_single_line_v1() {
    let ok = JsonOkEnvelope::new(json!({ "count": 2 }));
    let ok_line = ok.to_json_line().unwrap();
    assert!(!ok_line.contains('\n'));
    let parsed_ok: Value = serde_json::from_str(&ok_line).unwrap();
    assert_eq!(parsed_ok["v"], 1);
    assert_eq!(parsed_ok["ok"], true);
    assert_eq!(parsed_ok["data"]["count"], 2);

    let err = JsonErrorEnvelope::new("strict_approval_requires_tty", "fail closed", None);
    let err_line = err.to_json_line().unwrap();
    assert!(!err_line.contains('\n'));
    let parsed_err: Value = serde_json::from_str(&err_line).unwrap();
    assert_eq!(parsed_err["v"], 1);
    assert_eq!(parsed_err["ok"], false);
    assert_eq!(parsed_err["error"]["code"], "strict_approval_requires_tty");
}

// ============================================================================
// Terminal prefs set/show tests
// ============================================================================

#[tokio::test]
async fn prefs_cli_set_show_and_invalid_key() {
    let env = TempEnv::new("prefs");
    let path = TerminalPrefs::path_for(&env.cfg.data_dir);

    let rc1 = run_prefs_cli(
        &env.cfg,
        PrefsCliArgs {
            common: CommonCliArgs {
                ascii: true,
                no_color: true,
                ..Default::default()
            },
            action: PrefsAction::Set {
                key: "theme".to_owned(),
                value: "slate".to_owned(),
            },
        },
    )
    .await;
    assert_eq!(rc1, ExitCode::from(0));

    let rc2 = run_prefs_cli(
        &env.cfg,
        PrefsCliArgs {
            common: CommonCliArgs {
                json: true,
                ..Default::default()
            },
            action: PrefsAction::Set {
                key: "density".to_owned(),
                value: "compact".to_owned(),
            },
        },
    )
    .await;
    assert_eq!(rc2, ExitCode::from(0));

    // Atomic update preserves prior fields.
    let loaded = TerminalPrefs::load(&path);
    assert_eq!(loaded.theme, TerminalTheme::Slate);
    assert_eq!(loaded.density, TerminalDensity::Compact);

    let rendered = format_prefs_human(&path, &loaded, &ascii_caps());
    assert!(rendered.contains("slate"));
    assert!(rendered.contains("compact"));
    assert!(rendered.is_ascii());

    let rc_show = run_prefs_cli(
        &env.cfg,
        PrefsCliArgs {
            common: CommonCliArgs {
                json: true,
                ..Default::default()
            },
            action: PrefsAction::Show,
        },
    )
    .await;
    assert_eq!(rc_show, ExitCode::from(0));

    let rc_bad = run_prefs_cli(
        &env.cfg,
        PrefsCliArgs {
            common: CommonCliArgs {
                json: true,
                ..Default::default()
            },
            action: PrefsAction::Set {
                key: "nonexistent".to_owned(),
                value: "x".to_owned(),
            },
        },
    )
    .await;
    assert_eq!(rc_bad, ExitCode::from(2));
}
