//! Integration tests for `sovereign::status_cli` using mock axum servers on `127.0.0.1:0`.

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use clap::Parser;
use serde_json::{json, Value};
use sovereign::cli_output::{CliExit, TerminalCapabilities, ENVELOPE_VERSION};
use sovereign::config::SovereignConfig;
use sovereign::status_cli::{
    collect_status_report, format_status_human, report_exit_code, StatusCliArgs, StatusReport,
};
use sovereign_types::{ModelRole, NetStatus, SocketObservation};
use std::fs;
use std::path::PathBuf;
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
            "sovereign-status-cli-{label}-{}-{}",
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

async fn unused_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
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

fn color_unicode_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        stdin_tty: true,
        stdout_tty: true,
        stderr_tty: true,
        color: true,
        unicode: true,
    }
}

fn args_for(url: String, token: Option<&str>) -> StatusCliArgs {
    StatusCliArgs {
        watch: false,
        json: false,
        url: Some(url),
        token: token.map(str::to_owned),
        port: None,
        connect_only: true,
    }
}

fn sample_health_json() -> Value {
    json!({
        "status": "ok",
        "version": "0.1.0",
        "mode": "loopback",
        "instance_id": "inst-status-01"
    })
}

fn sample_status_json(net_status: NetStatus, audit_ok: bool) -> Value {
    json!({
        "model_resident": "qwen2.5-7b-instruct",
        "model_role": ModelRole::Reasoning,
        "gpu_queue_depth": 2,
        "vram_used_mb": 6144,
        "vram_total_mb": 16384,
        "net_status": net_status,
        "audit_ok": audit_ok,
        "sandbox_tier": "job_object",
        "kb_mode": "hybrid"
    })
}

fn sample_approvals_json() -> Value {
    json!({
        "pending": [
            {
                "id": "ap-1",
                "tool": "file_write",
                "args": { "path": "report.txt" },
                "risk": "medium"
            },
            {
                "id": "ap-2",
                "tool": "email_send",
                "args": { "to": "ops@example.local" },
                "risk": "high"
            },
            {
                "id": "ap-3",
                "tool": "shell_exec",
                "args": { "tier": "strict", "cmd": "whoami" },
                "risk": "high"
            },
            {
                "id": "ap-4",
                "tool": "ring_action",
                "args": { "preview": { "kind": "email", "subject": "Digest" } },
                "risk": "high"
            }
        ]
    })
}

#[tokio::test]
async fn happy_online_report_and_strict_counts() {
    let env = TempEnv::new("happy-online");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async { Json(sample_status_json(NetStatus::Clean, true)) }),
        )
        .route("/api/approvals", get(|| async { Json(sample_approvals_json()) }));
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.v, ENVELOPE_VERSION);
    assert_eq!(report.state, "online");
    assert_eq!(report_exit_code(&report), CliExit::Ok);
    assert_eq!(report.daemon_health.as_deref(), Some("ok"));
    assert_eq!(report.version.as_deref(), Some("0.1.0"));
    assert_eq!(report.instance_id.as_deref(), Some("inst-status-01"));
    assert_eq!(report.mode.as_deref(), Some("loopback"));
    assert_eq!(report.model_resident.as_deref(), Some("qwen2.5-7b-instruct"));
    assert_eq!(report.model_role, Some(ModelRole::Reasoning));
    assert_eq!(report.gpu_queue_depth, Some(2));
    assert_eq!(report.vram_used_mb, Some(6144));
    assert_eq!(report.vram_total_mb, Some(16384));
    assert_eq!(report.net_status.as_deref(), Some("air-gapped"));
    assert_eq!(report.audit_ok, Some(true));
    assert_eq!(report.pending_approvals, Some(4));
    assert_eq!(report.pending_strict, Some(3));
    assert_eq!(report.sandbox_tier.as_deref(), Some("job_object"));
    assert_eq!(report.kb_mode.as_deref(), Some("hybrid"));
    assert!(report.error_code.is_none());
    assert!(report.error_message.is_none());

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("air-gapped"), "human={human}");
    assert!(human.contains("audit ok"), "human={human}");
    assert!(human.contains("4 pending (3 strict)"), "human={human}");
    assert!(human.contains("inst-status-01"), "human={human}");
    assert!(human.contains("qwen2.5-7b-instruct"), "human={human}");
    assert!(human.contains("6.0/16.0 GB"), "human={human}");
    assert!(human.contains("2"), "human={human}");
    assert!(human.contains("hybrid"), "human={human}");
    assert!(human.contains("job_object"), "human={human}");
}

#[tokio::test]
async fn lan_scoped_remains_online() {
    let env = TempEnv::new("lan-scoped");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async {
                Json(sample_status_json(
                    NetStatus::LanScoped(vec![SocketObservation {
                        pid: 42,
                        protocol: "tcp4".to_owned(),
                        local_addr: "192.168.1.10:50000".to_owned(),
                        remote_addr: "192.168.1.25:587".to_owned(),
                    }]),
                    true,
                ))
            }),
        )
        .route(
            "/api/approvals",
            get(|| async { Json(json!({ "pending": [] })) }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.state, "online");
    assert_eq!(report_exit_code(&report), CliExit::Ok);
    assert_eq!(report.net_status.as_deref(), Some("LAN-scoped"));
    assert_eq!(report.pending_approvals, Some(0));
    assert_eq!(report.pending_strict, Some(0));

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("LAN-scoped"), "human={human}");
    assert!(human.contains("0 pending"), "human={human}");
    assert!(!human.contains("strict"), "human={human}");
}

#[tokio::test]
async fn degraded_on_audit_tampered_exits_1_and_prints_banner() {
    let env = TempEnv::new("audit-tampered");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async { Json(sample_status_json(NetStatus::Clean, false)) }),
        )
        .route(
            "/api/approvals",
            get(|| async { Json(json!({ "pending": [] })) }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.state, "degraded");
    assert_eq!(report.audit_ok, Some(false));
    assert_eq!(report_exit_code(&report), CliExit::Failed);

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("AUDIT TAMPERED"), "human={human}");
    assert!(human.contains("Error"), "human={human}");
}

#[tokio::test]
async fn degraded_on_net_violation_exits_1_and_prints_violation() {
    let env = TempEnv::new("net-violation");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async {
                Json(sample_status_json(
                    NetStatus::Violation(vec![SocketObservation {
                        pid: 99,
                        protocol: "tcp4".to_owned(),
                        local_addr: "192.168.1.10:51112".to_owned(),
                        remote_addr: "8.8.8.8:443".to_owned(),
                    }]),
                    true,
                ))
            }),
        )
        .route(
            "/api/approvals",
            get(|| async { Json(json!({ "pending": [] })) }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.state, "degraded");
    assert_eq!(report.net_status.as_deref(), Some("VIOLATION"));
    assert_eq!(report_exit_code(&report), CliExit::Failed);

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("VIOLATION"), "human={human}");
    assert!(human.contains("Error"), "human={human}");
}

#[tokio::test]
async fn auth_error_preserves_health_metadata_and_exits_1() {
    let env = TempEnv::new("auth-error");
    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                Json(json!({
                    "status": "ok",
                    "version": "0.2.3",
                    "mode": "lan",
                    "instance_id": "inst-auth-401"
                }))
            }),
        )
        .route(
            "/api/status",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "invalid token" })),
                )
                    .into_response()
            }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("bad-tok"))).await;
    assert_eq!(report.state, "auth_error");
    assert_eq!(report_exit_code(&report), CliExit::Failed);
    assert_eq!(report.instance_id.as_deref(), Some("inst-auth-401"));
    assert_eq!(report.version.as_deref(), Some("0.2.3"));
    assert_eq!(report.mode.as_deref(), Some("lan"));
    assert_eq!(report.daemon_health.as_deref(), Some("ok"));
    assert_eq!(report.error_code.as_deref(), Some("unauthorized"));
    assert!(report.error_message.is_some());

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("inst-auth-401"), "human={human}");
    assert!(human.contains("Error"), "human={human}");
}

#[tokio::test]
async fn http_500_status_reports_error_and_exits_1() {
    let env = TempEnv::new("http-500");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "boom" })),
                )
                    .into_response()
            }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.state, "error");
    assert_eq!(report_exit_code(&report), CliExit::Failed);
    assert_eq!(report.error_code.as_deref(), Some("http_500"));
    assert_eq!(report.error_message.as_deref(), Some("boom"));
    assert_eq!(report.instance_id.as_deref(), Some("inst-status-01"));
}

#[tokio::test]
async fn offline_with_token_exits_2() {
    let env = TempEnv::new("offline-token");
    let port = unused_port().await;
    let args = StatusCliArgs {
        url: None,
        port: Some(port),
        token: Some("some-token".to_owned()),
        connect_only: true,
        ..Default::default()
    };

    let report = collect_status_report(&env.cfg, &args).await;
    assert_eq!(report.state, "offline");
    assert_eq!(report_exit_code(&report), CliExit::Usage);
    assert_ne!(report.error_code.as_deref(), Some("no_token"));
    assert!(report.error_message.is_some());

    let human = format_status_human(&report, &ascii_caps());
    assert!(human.contains("OFFLINE"), "human={human}");
    assert!(human.contains("Error"), "human={human}");
}

#[tokio::test]
async fn offline_without_token_sets_no_token_and_exits_2() {
    let env = TempEnv::new("offline-no-token");
    let port = unused_port().await;
    let args = StatusCliArgs {
        url: None,
        port: Some(port),
        token: None,
        connect_only: true,
        ..Default::default()
    };

    let report = collect_status_report(&env.cfg, &args).await;
    assert_eq!(report.state, "offline");
    assert_eq!(report_exit_code(&report), CliExit::Usage);
    if std::env::var_os("MAOS_SOVEREIGN_TOKEN")
        .is_none_or(|v| v.to_string_lossy().trim().is_empty())
    {
        assert_eq!(report.error_code.as_deref(), Some("no_token"));
    }
    assert!(report.error_message.is_some());
}

#[tokio::test]
async fn escape_injection_is_sanitized_from_daemon_fields() {
    let env = TempEnv::new("escape-injection");
    let csi = "\x1b[31mRED\x1b[0m";
    let c1_csi = "\u{009B}2J";
    let osc_bel = "\x1b]0;spoof-title\x07";
    let osc_link = "\x1b]8;;https://evil.invalid\x07click\x1b]8;;\x07";
    let bidi_rlo = "\u{202E}txt.exe";
    let bidi_alm = "\u{061C}rtl";

    let evil_health = json!({
        "status": "ok",
        "version": format!("1.0{csi}"),
        "mode": format!("loopback{c1_csi}"),
        "instance_id": format!("inst{osc_bel}{bidi_rlo}")
    });
    let evil_status = json!({
        "model_resident": format!("m{osc_link}{bidi_alm}"),
        "model_role": ModelRole::Code,
        "gpu_queue_depth": 0,
        "vram_used_mb": 1024,
        "vram_total_mb": 8192,
        "net_status": NetStatus::MonitorError(format!("err{csi}{c1_csi}{osc_bel}{bidi_rlo}")),
        "audit_ok": true,
        "sandbox_tier": format!("tier{csi}"),
        "kb_mode": format!("hybrid{osc_bel}")
    });

    let app = Router::new()
        .route("/api/health", get(move || async move { Json(evil_health.clone()) }))
        .route("/api/status", get(move || async move { Json(evil_status.clone()) }))
        .route(
            "/api/approvals",
            get(|| async { Json(json!({ "pending": [] })) }),
        );
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    assert_eq!(report.state, "degraded");
    assert_eq!(report_exit_code(&report), CliExit::Failed);

    let human = format_status_human(&report, &ascii_caps());
    assert!(!human.contains('\x1b'), "ESC leaked: {human:?}");
    assert!(!human.contains('\u{009B}'), "C1 CSI leaked: {human:?}");
    assert!(!human.contains('\x07'), "BEL leaked: {human:?}");
    assert!(!human.contains('\u{202E}'), "RLO bidi leaked: {human:?}");
    assert!(!human.contains('\u{061C}'), "ALM bidi leaked: {human:?}");
    assert!(!human.contains("spoof-title"), "OSC payload leaked: {human:?}");
    assert!(!human.contains("evil.invalid"), "OSC link leaked: {human:?}");
}

#[tokio::test]
async fn no_color_ascii_and_color_unicode_formatting() {
    let env = TempEnv::new("formatting");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async { Json(sample_status_json(NetStatus::Clean, true)) }),
        )
        .route("/api/approvals", get(|| async { Json(sample_approvals_json()) }));
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;

    let plain = format_status_human(&report, &ascii_caps());
    assert!(!plain.contains('\x1b'), "NO_COLOR emitted ANSI: {plain:?}");
    assert!(plain.is_ascii(), "ASCII fallback contained non-ASCII: {plain:?}");
    assert!(plain.contains("air-gapped"));
    assert!(plain.contains("audit ok"));
    assert!(plain.contains("4 pending (3 strict)"));

    let styled = format_status_human(&report, &color_unicode_caps());
    assert!(styled.contains('\x1b'), "color mode should emit ANSI");
    assert!(styled.contains('\u{2500}'), "unicode mode should emit box rule");
    assert!(styled.contains("air-gapped"));
    assert!(styled.contains("audit ok"));
}

#[tokio::test]
async fn json_schema_is_single_line_v1_with_expected_fields() {
    let env = TempEnv::new("json-schema");
    let app = Router::new()
        .route("/api/health", get(|| async { Json(sample_health_json()) }))
        .route(
            "/api/status",
            get(|| async { Json(sample_status_json(NetStatus::Clean, true)) }),
        )
        .route("/api/approvals", get(|| async { Json(sample_approvals_json()) }));
    let srv = MockServer::spawn(app).await;

    let report = collect_status_report(&env.cfg, &args_for(srv.url.clone(), Some("tok"))).await;
    let line = serde_json::to_string(&report).unwrap();
    assert!(!line.contains('\n'), "JSON output must be single line: {line}");

    let parsed: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed["v"], 1);
    assert_eq!(parsed["state"], "online");
    assert_eq!(parsed["net_status"], "air-gapped");
    assert_eq!(parsed["audit_ok"], true);
    assert_eq!(parsed["pending_approvals"], 4);
    assert_eq!(parsed["pending_strict"], 3);

    for key in [
        "v",
        "state",
        "base_url",
        "daemon_health",
        "version",
        "instance_id",
        "mode",
        "model_resident",
        "model_role",
        "gpu_queue_depth",
        "vram_used_mb",
        "vram_total_mb",
        "net_status",
        "audit_ok",
        "pending_approvals",
        "pending_strict",
        "sandbox_tier",
        "kb_mode",
        "data_dir",
        "error_code",
        "error_message",
    ] {
        assert!(parsed.get(key).is_some(), "missing key `{key}` in {line}");
    }

    let round_trip: StatusReport = serde_json::from_str(&line).unwrap();
    assert_eq!(round_trip, report);
}

#[test]
fn status_cli_args_parse_all_flags() {
    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        status: StatusCliArgs,
    }

    let parsed = Wrapper::try_parse_from([
        "status",
        "--watch",
        "--json",
        "--url",
        "http://127.0.0.1:7341",
        "--token",
        "secret",
        "--port",
        "7341",
        "--connect-only",
    ])
    .unwrap();
    assert!(parsed.status.watch);
    assert!(parsed.status.json);
    assert_eq!(parsed.status.url.as_deref(), Some("http://127.0.0.1:7341"));
    assert_eq!(parsed.status.token.as_deref(), Some("secret"));
    assert_eq!(parsed.status.port, Some(7341));
    assert!(parsed.status.connect_only);
}
