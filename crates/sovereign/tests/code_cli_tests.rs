//! Tests for `sovereign::code_cli` (clap parsing, mock Axum round-trips, SSE replay, sanitization).

use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use futures_util::stream;
use serde_json::{json, Value};
use sovereign::cli_output::{CliExit, TerminalCapabilities};
use sovereign::code_cli::{
    execute_code_command, execute_code_command_with_policy, format_code_config_human,
    format_code_file_read_human, format_code_search_human, format_code_sessions_human,
    CodeCliArgs, CodeCommand,
};
use sovereign::daemon_client::code::{
    CodeConfigInfo, CodeFileReadResult, CodeSearchMatch, CodeSearchResult, CodeSessionInfo,
};
use sovereign::daemon_client::reconnect::ReconnectPolicy;
use sovereign::daemon_client::DaemonClient;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Parser)]
struct Wrapper {
    #[command(flatten)]
    code: CodeCliArgs,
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

fn temp_file(label: &str, contents: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "sovereign-code-cli-{label}-{}-{}.txt",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    fs::write(&path, contents).unwrap();
    path
}

fn parse_args(argv: &[&str]) -> CodeCliArgs {
    let mut full = Vec::with_capacity(argv.len() + 1);
    full.push("code");
    full.extend_from_slice(argv);
    Wrapper::try_parse_from(full).unwrap().code
}

#[test]
fn clap_parses_all_subcommands_and_global_flags() {
    let cfg = parse_args(&["config", "--json", "--connect-only", "--no-color", "--ascii"]);
    assert!(matches!(cfg.command, CodeCommand::Config));
    assert!(cfg.json);
    assert!(cfg.connect_only);
    assert!(cfg.no_color);
    assert!(cfg.ascii);

    let new_cmd = parse_args(&["new", "--workspace", "/tmp/ws", "--url", "http://127.0.0.1:7341"]);
    assert!(matches!(
        new_cmd.command,
        CodeCommand::New { workspace: Some(ref ws) } if ws == "/tmp/ws"
    ));
    assert_eq!(new_cmd.url.as_deref(), Some("http://127.0.0.1:7341"));

    let files = parse_args(&["files", "cs-1", "--path", "src/app"]);
    assert!(matches!(
        files.command,
        CodeCommand::Files { ref session_id, path: Some(ref p) }
            if session_id == "cs-1" && p == "src/app"
    ));

    let save = parse_args(&[
        "save",
        "cs-1",
        "src/lib.rs",
        "--from",
        "local.rs",
        "--base-sha256",
        "deadbeef",
        "--token",
        "tok",
        "--port",
        "7341",
    ]);
    assert!(matches!(
        save.command,
        CodeCommand::Save {
            ref session_id,
            ref path,
            ref from,
            ref base_sha256,
        } if session_id == "cs-1"
            && path == "src/lib.rs"
            && from.to_string_lossy() == "local.rs"
            && base_sha256 == "deadbeef"
    ));
    assert_eq!(save.token.as_deref(), Some("tok"));
    assert_eq!(save.port, Some(7341));

    let ask = parse_args(&["ask", "cs-1", "explain main", "--ndjson"]);
    assert!(matches!(
        ask.command,
        CodeCommand::Ask { ref session_id, ref message }
            if session_id == "cs-1" && message == "explain main"
    ));
    assert!(ask.ndjson);

    let events = parse_args(&["events", "cs-1", "--ndjson"]);
    assert!(matches!(
        events.command,
        CodeCommand::Events { ref session_id } if session_id == "cs-1"
    ));
    assert!(events.ndjson);
}

#[test]
fn human_formatters_sanitize_escape_and_bidi_payloads() {
    let caps = ascii_caps();
    let cfg_info = CodeConfigInfo {
        enabled: true,
        repo_root: "/repo\x1b[31mRED\x1b[0m\u{202E}exe".to_owned(),
        context_window: 32768,
        is_admin: Some(true),
    };
    let rendered_cfg = format_code_config_human(&cfg_info, &caps);
    assert!(!rendered_cfg.contains('\x1b'));
    assert!(!rendered_cfg.contains('\u{202E}'));
    assert!(rendered_cfg.contains("/repoREDexe"));

    let sessions = vec![CodeSessionInfo {
        session_id: "s1\x1b]0;spoof\x07".to_owned(),
        repo_root: "/ws\u{009B}2J".to_owned(),
        pinned_file: None,
        created_at: None,
        git_branch: Some("main\u{061C}".to_owned()),
        active: Some(true),
    }];
    let rendered_sessions = format_code_sessions_human(&sessions, &caps);
    assert!(!rendered_sessions.contains('\x1b'));
    assert!(!rendered_sessions.contains('\x07'));
    assert!(!rendered_sessions.contains('\u{009B}'));
    assert!(!rendered_sessions.contains('\u{061C}'));
    assert!(!rendered_sessions.contains("spoof"));

    let search = CodeSearchResult {
        matches: vec![CodeSearchMatch {
            path: "a.rs".to_owned(),
            line: 10,
            column: 2,
            text: "fn main() \x1b[32m{}\x1b[0m".to_owned(),
        }],
        truncated: false,
    };
    let rendered_search = format_code_search_human(&search, &caps);
    assert!(!rendered_search.contains('\x1b'));
    assert!(rendered_search.contains("a.rs:10:2"));

    let read = CodeFileReadResult {
        path: "a.rs".to_owned(),
        content: "line1\x1b[31m!\x1b[0m\nline2".to_owned(),
        sha256: "abc123".to_owned(),
        size: 11,
    };
    let rendered_read = format_code_file_read_human(&read, &caps);
    assert!(!rendered_read.contains('\x1b'));
    assert!(rendered_read.contains("line1!\nline2"));
}

#[tokio::test]
async fn mock_daemon_sessions_files_read_save_and_conflict() {
    let saved_payload = Arc::new(Mutex::new(None::<Value>));
    let saved_capture = Arc::clone(&saved_payload);

    let app = Router::new()
        .route(
            "/api/code/sessions",
            get(|| async {
                Json(json!({
                    "sessions": [
                        {
                            "session_id": "cs-1",
                            "repo_root": "/workspace/demo",
                            "git_branch": "feat/cli-tui",
                            "active": true
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/code/sessions/{id}/files",
            get(
                |Path(id): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                    Json(json!({
                        "session_id": id,
                        "repo_root": "/workspace/demo",
                        "path": q.get("path").cloned().unwrap_or_default(),
                        "files": ["src/main.rs", "src/lib.rs"],
                        "entries": [],
                        "count": 2,
                        "truncated": false
                    }))
                },
            ),
        )
        .route(
            "/api/code/sessions/{id}/file",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                Json(json!({
                    "path": q.get("path").cloned().unwrap_or_default(),
                    "content": "fn main() {}\n",
                    "sha256": "aaa111",
                    "size": 13
                }))
            })
            .put(move |Json(body): Json<Value>| {
                let capture = Arc::clone(&saved_capture);
                async move {
                    *capture.lock().unwrap() = Some(body.clone());
                    if body.get("base_sha256").and_then(Value::as_str) != Some("aaa111") {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({
                                "error": "sha_conflict: base hash mismatch"
                            })),
                        )
                            .into_response();
                    }
                    Json(json!({
                        "ok": true,
                        "path": body["path"],
                        "sha256": "bbb222",
                        "size": body["content"].as_str().unwrap_or("").len()
                    }))
                    .into_response()
                }
            }),
        );
    let srv = MockServer::spawn(app).await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();
    let caps = ascii_caps();

    // Sessions JSON round-trip.
    let mut buf = Vec::new();
    let exit = execute_code_command(&client, &parse_args(&["sessions", "--json"]), &caps, &mut buf).await;
    assert_eq!(exit, CliExit::Ok);
    let parsed: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(parsed["v"], 1);
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["sessions"][0]["session_id"], "cs-1");

    // Files round-trip with --path.
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&["files", "cs-1", "--path", "src", "--json"]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let parsed: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(parsed["path"], "src");
    assert_eq!(parsed["files"][0], "src/main.rs");

    // Read round-trip.
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&["read", "cs-1", "src/main.rs", "--json"]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let parsed: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(parsed["sha256"], "aaa111");
    assert_eq!(parsed["content"], "fn main() {}\n");

    // Save preserves base_sha256 and succeeds on match.
    let local = temp_file("save-ok", "fn main() { println!(\"ok\"); }\n");
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&[
            "save",
            "cs-1",
            "src/main.rs",
            "--from",
            local.to_str().unwrap(),
            "--base-sha256",
            "aaa111",
            "--json",
        ]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let sent = saved_payload.lock().unwrap().clone().unwrap();
    assert_eq!(sent["base_sha256"], "aaa111");
    assert_eq!(sent["path"], "src/main.rs");
    let parsed: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(parsed["sha256"], "bbb222");

    // Save fails with exit 1 on stale base_sha256 conflict.
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&[
            "save",
            "cs-1",
            "src/main.rs",
            "--from",
            local.to_str().unwrap(),
            "--base-sha256",
            "stale",
            "--json",
        ]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Failed);

    let _ = fs::remove_file(local);
}

#[tokio::test]
async fn disabled_code_and_empty_base_sha_return_usage_exit_2() {
    let app = Router::new().route(
        "/api/code/config",
        get(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "code_disabled: disabled in config" })),
            )
                .into_response()
        }),
    );
    let srv = MockServer::spawn(app).await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();
    let caps = ascii_caps();

    let mut buf = Vec::new();
    let exit = execute_code_command(&client, &parse_args(&["config", "--json"]), &caps, &mut buf).await;
    assert_eq!(exit, CliExit::Usage);

    let local = temp_file("save-empty", "x");
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&[
            "save",
            "cs-1",
            "a.rs",
            "--from",
            local.to_str().unwrap(),
            "--base-sha256",
            "   ",
        ]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Usage);

    // Conflicting --json + --ndjson rejected with exit 2.
    buf.clear();
    let exit = execute_code_command(
        &client,
        &parse_args(&["sessions", "--json", "--ndjson"]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Usage);

    let _ = fs::remove_file(local);
}

#[tokio::test]
async fn ask_and_supervised_events_stream_ndjson_with_gap_and_completion() {
    let app = Router::new()
        .route(
            "/api/health",
            get(|| async {
                Json(json!({
                    "status": "ok",
                    "version": "0.1.0",
                    "mode": "loopback",
                    "instance_id": "inst-code-1"
                }))
            }),
        )
        .route(
            "/api/code/sessions/{id}/messages",
            post(|| async {
                let events = vec![
                    Ok::<Event, Infallible>(
                        Event::default()
                            .id("1")
                            .event("code.delta")
                            .data(r#"{"delta":"hello "}"#),
                    ),
                    Ok(Event::default()
                        .id("2")
                        .event("code.delta")
                        .data(r#"{"delta":"world"}"#)),
                    Ok(Event::default()
                        .id("3")
                        .event("code.turn.completed")
                        .data(r#"{"summary":"done"}"#)),
                ];
                Sse::new(stream::iter(events)).keep_alive(KeepAlive::default())
            }),
        )
        .route(
            "/api/code/sessions/{id}/events",
            get(|| async {
                let events = vec![
                    Ok::<Event, Infallible>(
                        Event::default()
                            .id("1")
                            .event("code.delta")
                            .data(r#"{"delta":"part1"}"#),
                    ),
                    Ok(Event::default()
                        .id("4")
                        .event("code.turn.completed")
                        .data(r#"{"summary":"finished"}"#)),
                ];
                Sse::new(stream::iter(events)).keep_alive(KeepAlive::default())
            }),
        );
    let srv = MockServer::spawn(app).await;
    let client = DaemonClient::new(&srv.url, "tok").unwrap();
    let caps = ascii_caps();

    // `ask --ndjson` emits versioned NDJSON frames.
    let mut buf = Vec::new();
    let exit = execute_code_command(
        &client,
        &parse_args(&["ask", "cs-1", "hi", "--ndjson"]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let lines: Vec<Value> = String::from_utf8(buf)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["v"], 1);
    assert_eq!(lines[0]["seq"], 1);
    assert_eq!(lines[0]["event"], "code.delta");
    assert_eq!(lines[2]["event"], "code.turn.completed");

    // `ask --json` emits single summary JSON object.
    let mut buf = Vec::new();
    let exit = execute_code_command(
        &client,
        &parse_args(&["ask", "cs-1", "hi", "--json"]),
        &caps,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let summary: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(summary["v"], 1);
    assert_eq!(summary["ok"], true);
    assert_eq!(summary["text"], "hello world");
    assert_eq!(summary["terminal_event"], "code.turn.completed");

    // `events --ndjson` detects seq gap (1 -> 4) and stops on code.turn.completed.
    let mut buf = Vec::new();
    let fast_policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        multiplier: 2,
        max_attempts: Some(2),
    };
    let exit = execute_code_command_with_policy(
        &client,
        &parse_args(&["events", "cs-1", "--ndjson"]),
        &caps,
        fast_policy,
        &mut buf,
    )
    .await;
    assert_eq!(exit, CliExit::Ok);
    let lines: Vec<Value> = String::from_utf8(buf)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["event"], "code.delta");
    assert_eq!(lines[1]["event"], "gap");
    assert_eq!(lines[1]["data"]["missing_count"], 2);
    assert_eq!(lines[2]["event"], "code.turn.completed");
}
