//! Phase 2 Ring CLI tests: non-TTY approval matrix, supervised SSE NDJSON
//! translation, and CLI subprocess behaviour against a mock daemon.

use serde_json::{json, Value};
use sovereign::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use sovereign::daemon_client::ring::RingStreamFrameEvent;
use sovereign::daemon_client::DaemonClient;
use sovereign::ring_cli::{is_strict_approval_event, non_tty_decision, NonTtyPolicy};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

#[test]
fn non_tty_decision_full_matrix() {
    // No --json/--ndjson.
    assert_eq!(
        non_tty_decision(false, true, "safe", false),
        NonTtyPolicy::AllowSafe
    );
    assert_eq!(
        non_tty_decision(false, false, "safe", false),
        NonTtyPolicy::DenyNoTty
    );
    assert_eq!(
        non_tty_decision(false, true, "confirm", false),
        NonTtyPolicy::DenyNoTty
    );
    assert_eq!(
        non_tty_decision(false, false, "confirm", false),
        NonTtyPolicy::DenyNoTty
    );
    assert_eq!(
        non_tty_decision(false, true, "strict", false),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(false, false, "strict", false),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(false, true, "", false),
        NonTtyPolicy::DenyNoTty
    );
    // Tier matching is trimmed and case-insensitive.
    assert_eq!(
        non_tty_decision(false, true, " SAFE ", false),
        NonTtyPolicy::AllowSafe
    );

    // With --json/--ndjson.
    assert_eq!(
        non_tty_decision(true, false, "safe", false),
        NonTtyPolicy::ReadJsonDecision
    );
    assert_eq!(
        non_tty_decision(true, true, "safe", false),
        NonTtyPolicy::ReadJsonDecision
    );
    assert_eq!(
        non_tty_decision(true, false, "confirm", false),
        NonTtyPolicy::ReadJsonDecision
    );
    assert_eq!(
        non_tty_decision(true, true, "confirm", false),
        NonTtyPolicy::ReadJsonDecision
    );
    assert_eq!(
        non_tty_decision(true, false, "strict", false),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(true, true, "strict", false),
        NonTtyPolicy::DenyStrictNoTty
    );
    // Unknown tiers fail closed even in machine mode.
    assert_eq!(
        non_tty_decision(true, false, "none", false),
        NonTtyPolicy::DenyNoTty
    );
    assert_eq!(
        non_tty_decision(true, false, "", false),
        NonTtyPolicy::DenyNoTty
    );

    // A strict tool/preview overrides a benign-looking tier in both modes.
    assert_eq!(
        non_tty_decision(false, true, "safe", true),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(true, false, "safe", true),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(true, false, "confirm", true),
        NonTtyPolicy::DenyStrictNoTty
    );
    assert_eq!(
        non_tty_decision(false, false, "confirm", true),
        NonTtyPolicy::DenyStrictNoTty
    );
}

#[test]
fn is_strict_approval_event_detection() {
    assert!(is_strict_approval_event(&json!({
        "tool": "email_send",
        "tier": "confirm",
        "preview": {},
    })));
    assert!(is_strict_approval_event(&json!({
        "tool": "move_files",
        "tier": "strict",
        "preview": {},
    })));
    assert!(is_strict_approval_event(&json!({
        "tool": "move_files",
        "tier": "confirm",
        "preview": { "kind": "email" },
    })));
    assert!(!is_strict_approval_event(&json!({
        "tool": "move_files",
        "tier": "confirm",
        "preview": { "kind": "file_ops" },
    })));
    assert!(!is_strict_approval_event(&json!({
        "tool": "read_document",
        "tier": "safe",
        "preview": { "reason": "t" },
    })));
    assert!(!is_strict_approval_event(&json!({})));
    assert!(!is_strict_approval_event(&json!({ "preview": "email" })));
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!(
            "maos_ring_cli_p2_{label}_{pid}_{nanos}_{n}"
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone)]
struct ApprovalSpec {
    tier: String,
    tool: String,
    preview: Value,
}

#[derive(Debug, Clone)]
enum MockScenario {
    SimpleRun,
    EscapeRun,
    RunsList,
    Approval(ApprovalSpec),
    AttachGapReset,
    AttachUnsequenced,
}

struct MockDaemon {
    _tmp: TempDirGuard,
    cfg_path: PathBuf,
    base_url: String,
    token: String,
    decisions: Arc<Mutex<Vec<Value>>>,
    get_run_calls: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn sse_frame(seq: u64, event: &str, data: &Value) -> String {
    format!("id: {seq}\nevent: {event}\ndata: {data}\n\n")
}

fn escape_payload() -> String {
    "ok\u{1b}[31mRED\u{1b}[0m\u{1b}]8;;https://evil.invalid\u{07}LINK\u{202e}txt.exe\nsecond\tline"
        .to_owned()
}

fn simple_run_body() -> String {
    let mut body = sse_frame(
        1,
        "run_started",
        &json!({"run_id": "rr_mock", "user": "local:tester", "prompt": "Find inv files"}),
    );
    body.push_str(&sse_frame(
        2,
        "token",
        &json!({"delta": "Found inv.pdf", "draft": false}),
    ));
    body.push_str(&sse_frame(
        3,
        "done",
        &json!({"status": "completed", "duration_ms": 10, "summary": "done mock"}),
    ));
    body
}

fn escape_run_body() -> String {
    let mut body = sse_frame(
        1,
        "run_started",
        &json!({"run_id": "rr_mock", "user": "local:tester"}),
    );
    body.push_str(&sse_frame(
        2,
        "token",
        &json!({"delta": escape_payload(), "draft": false}),
    ));
    body.push_str(&sse_frame(
        3,
        "done",
        &json!({
            "status": "completed",
            "duration_ms": 1,
            "summary": format!("summary {}", escape_payload()),
        }),
    ));
    body
}

fn attach_gap_reset_body(call: usize) -> String {
    if call == 0 {
        let mut body = sse_frame(1, "plan", &json!({"step": 1}));
        body.push_str(&sse_frame(2, "plan", &json!({"step": 2})));
        body
    } else {
        let mut body = sse_frame(1, "plan", &json!({"step": 100}));
        // Duplicate seq=1 in the same connection: supervisor drops it.
        body.push_str(&sse_frame(1, "plan", &json!({"step": 100})));
        // Skipped seq=2: visible gap before seq=3.
        body.push_str(&sse_frame(3, "plan", &json!({"step": 3})));
        body.push_str(&sse_frame(
            4,
            "done",
            &json!({"status": "completed", "duration_ms": 1}),
        ));
        body
    }
}

fn attach_unsequenced_body(call: usize) -> String {
    if call == 0 {
        let mut body = sse_frame(1, "plan", &json!({"step": 1}));
        body.push_str(&format!(
            "event: token\ndata: {}\n\n",
            json!({"delta": "hel", "draft": false})
        ));
        body.push_str(&sse_frame(0, "thinking", &json!({"text": "hmm"})));
        body
    } else {
        let mut body = sse_frame(1, "plan", &json!({"step": 1}));
        body.push_str(&sse_frame(
            2,
            "done",
            &json!({"status": "completed", "duration_ms": 1}),
        ));
        body
    }
}

struct ApprovalStreamState {
    sent_approval: bool,
    finished: bool,
    decisions: Arc<Mutex<Vec<Value>>>,
    approval_data: Value,
    done_data: Value,
}

fn approval_sse_response(
    spec: &ApprovalSpec,
    decisions: Arc<Mutex<Vec<Value>>>,
) -> axum::response::Response {
    use axum::response::{IntoResponse, Sse};
    use axum::response::sse::Event;
    use futures_util::StreamExt as _;

    let state = ApprovalStreamState {
        sent_approval: false,
        finished: false,
        decisions,
        approval_data: json!({
            "id": "apr_mock",
            "run_id": "rr_mock",
            "step_id": "a.send",
            "tool": spec.tool,
            "tier": spec.tier,
            "summary": "mock approval",
            "preview": spec.preview,
        }),
        done_data: json!({
            "status": "partial",
            "duration_ms": 1,
            "summary": "partial mock",
        }),
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        if state.finished {
            return None;
        }
        if !state.sent_approval {
            state.sent_approval = true;
            let ev = Event::default()
                .id("1")
                .event("approval_required")
                .data(state.approval_data.to_string());
            return Some((Ok::<_, std::convert::Infallible>(ev), state));
        }
        // Hold the stream open until the CLI posts its decision (with a
        // bounded fallback so a broken CLI cannot hang the test forever).
        for _ in 0..300 {
            if !state.decisions.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        state.finished = true;
        let ev = Event::default()
            .id("2")
            .event("done")
            .data(state.done_data.to_string());
        Some((Ok::<_, std::convert::Infallible>(ev), state))
    })
    .boxed();
    Sse::new(stream).into_response()
}

async fn spawn_mock_daemon(
    label: &str,
    scenario: MockScenario,
    reset_after_health_calls: usize,
) -> MockDaemon {
    use axum::extract::Path as AxumPath;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;

    let tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("data");
    let workspace_dir = tmp.path().join("workspace");
    let bots_dir = tmp.path().join("bots");
    let recipes_dir = tmp.path().join("recipes");
    let downloads = tmp.path().join("roots").join("downloads");
    let desktop = tmp.path().join("roots").join("desktop");
    let documents = tmp.path().join("roots").join("documents");
    for dir in [
        &data_dir,
        &workspace_dir,
        &bots_dir,
        &recipes_dir,
        &downloads,
        &desktop,
        &documents,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Lead\"\ndescription = \"Coordinates\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Coordinate.\"\n",
    )
    .unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        r#"[server]
bind_host = "127.0.0.1"
port = 0
data_dir = "./data"
workspace_root = "./workspace"
bots_dir = "./bots"

[ring]
enabled = true
recipes_dir = "./recipes"

[ring.roots]
downloads = "./roots/downloads"
desktop = "./roots/desktop"
documents = "./roots/documents"
"#,
    )
    .unwrap();

    let health_calls = Arc::new(AtomicUsize::new(0));
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let get_run_calls = Arc::new(AtomicUsize::new(0));
    let decisions: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    let hc = Arc::clone(&health_calls);
    let health_app = get(move || {
        let hc = Arc::clone(&hc);
        async move {
            let n = hc.fetch_add(1, Ordering::SeqCst);
            let inst = if n >= reset_after_health_calls {
                "inst-2"
            } else {
                "inst-1"
            };
            axum::Json(json!({
                "status": "ok",
                "version": "test",
                "mode": "loopback",
                "instance_id": inst,
            }))
        }
    });

    let gc = Arc::clone(&get_run_calls);
    let get_run_app = get(move || {
        let gc = Arc::clone(&gc);
        async move {
            gc.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({
                "run": {
                    "run_id": "rr_mock",
                    "status": "running",
                    "summary": "",
                },
                "plan": { "mode": "run", "revision": 1, "steps": [] },
            }))
        }
    });

    let sc = Arc::clone(&stream_calls);
    let scen = scenario.clone();
    let dec_events = Arc::clone(&decisions);
    let events_app = get(move || {
        let sc = Arc::clone(&sc);
        let scen = scen.clone();
        let dec = Arc::clone(&dec_events);
        async move {
            match &scen {
                MockScenario::Approval(spec) => approval_sse_response(spec, dec),
                _ => {
                    let n = sc.fetch_add(1, Ordering::SeqCst);
                    let body = match &scen {
                        MockScenario::SimpleRun | MockScenario::RunsList => simple_run_body(),
                        MockScenario::EscapeRun => escape_run_body(),
                        MockScenario::AttachGapReset => attach_gap_reset_body(n),
                        MockScenario::AttachUnsequenced => attach_unsequenced_body(n),
                        MockScenario::Approval(_) => unreachable!("handled above"),
                    };
                    ([("content-type", "text/event-stream")], body).into_response()
                }
            }
        }
    });

    let dec_post = Arc::clone(&decisions);
    let approval_app = post(
        move |AxumPath(id): AxumPath<String>, axum::Json(body): axum::Json<Value>| {
            let dec = Arc::clone(&dec_post);
            async move {
                let allow = body
                    .get("allow")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let response_id = id.clone();
                dec.lock()
                    .unwrap()
                    .push(json!({ "id": id, "allow": allow }));
                axum::Json(json!({
                    "ok": true,
                    "id": response_id,
                    "decision": if allow { "allowed" } else { "denied" },
                }))
            }
        },
    );

    let app = Router::new()
        .route("/api/health", health_app)
        .route(
            "/api/ring/config",
            get(|| async {
                axum::Json(json!({ "user": "local:tester" }))
            }),
        )
        .route(
            "/api/ring/runs",
            get(|| async {
                axum::Json(json!({
                    "runs": [{
                        "run_id": "rr_mock",
                        "status": "completed",
                        "prompt": "mock prompt",
                    }],
                }))
            })
            .post(|| async {
                (
                    StatusCode::CREATED,
                    axum::Json(json!({
                        "run_id": "rr_mock",
                        "thread_id": "th_mock",
                        "events_url": "/api/ring/runs/rr_mock/events",
                    })),
                )
                    .into_response()
            }),
        )
        .route("/api/ring/runs/{run_id}", get_run_app)
        .route(
            "/api/ring/runs/{run_id}/cancel",
            post(|| async { axum::Json(json!({ "ok": true })) }),
        )
        .route("/api/ring/runs/{run_id}/events", events_app)
        .route("/api/approvals/{id}", approval_app);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    MockDaemon {
        _tmp: tmp,
        cfg_path,
        base_url: format!("http://{addr}"),
        token: "phase2-token".to_owned(),
        decisions,
        get_run_calls,
        handle,
    }
}

fn run_cli_blocking(
    cfg_path: &Path,
    base_url: &str,
    token: &str,
    args: &[String],
    stdin_bytes: Option<&[u8]>,
) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sovereign"));
    cmd.env("SOVEREIGN_CONFIG", cfg_path);
    cmd.env("NO_COLOR", "1");
    cmd.arg("ring")
        .arg("--connect-only")
        .arg("--url")
        .arg(base_url)
        .arg("--token")
        .arg(token)
        .args(args.iter().map(String::as_str));
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    if let Some(bytes) = stdin_bytes {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(bytes).unwrap();
        drop(stdin);
    }
    child.wait_with_output().unwrap()
}

async fn run_mock_cli(
    mock: &MockDaemon,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
) -> std::process::Output {
    let cfg = mock.cfg_path.clone();
    let url = mock.base_url.clone();
    let tok = mock.token.clone();
    let owned_args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let owned_stdin: Option<Vec<u8>> = stdin_bytes.map(|b| b.to_vec());
    tokio::task::spawn_blocking(move || {
        run_cli_blocking(
            &cfg,
            &url,
            &tok,
            &owned_args,
            owned_stdin.as_deref(),
        )
    })
    .await
    .unwrap()
}

fn parse_ndjson_lines(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("bad ndjson {line}: {e}"));
        assert_eq!(val["v"], 1, "missing version envelope: {line}");
        assert!(val.as_object().unwrap().contains_key("seq"), "{line}");
        assert!(val.as_object().unwrap().contains_key("event"), "{line}");
        assert!(val.as_object().unwrap().contains_key("data"), "{line}");
        out.push(val);
    }
    out
}

fn event_names(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .map(|v| v["event"].as_str().unwrap_or("").to_owned())
        .collect()
}

fn approval_spec(tier: &str, tool: &str, preview: Value) -> MockScenario {
    MockScenario::Approval(ApprovalSpec {
        tier: tier.to_owned(),
        tool: tool.to_owned(),
        preview,
    })
}

async fn collect_supervised(
    mock: &MockDaemon,
    run_id: &str,
) -> Vec<SupervisedUpdate<RingStreamFrameEvent>> {
    let client = DaemonClient::new(mock.base_url.clone(), mock.token.clone()).unwrap();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    client
        .ring_stream_events_supervised(
            run_id,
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
    let mut updates = Vec::new();
    while let Ok(u) = rx.try_recv() {
        updates.push(u);
    }
    updates
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mock_supervisor_dedupes_gap_and_resets_on_instance_change() {
    // Direct supervisor: first health call observes inst-1, the reconnect
    // health call observes inst-2 and resets the cursor.
    let mock = spawn_mock_daemon("sup_reset", MockScenario::AttachGapReset, 1).await;
    let updates = collect_supervised(&mock, "rr_mock").await;

    let steps: Vec<u64> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => ev.data.get("step").and_then(Value::as_u64),
            _ => None,
        })
        .collect();
    assert_eq!(steps, vec![1, 2, 100, 3], "duplicate seq must be dropped: {updates:?}");

    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Gap {
                expected_after: 1,
                received_seq: Some(3),
                missing_count: Some(1),
                ..
            }
        )),
        "expected visible gap for skipped seq; got {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::InstanceReset {
                previous_instance_id,
                current_instance_id,
                previous_last_seq: 2,
            } if previous_instance_id == "inst-1" && current_instance_id == "inst-2"
        )),
        "expected instance reset; got {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Snapshot(v) if v["run"]["run_id"] == "rr_mock"
        )),
        "expected snapshot refetch; got {updates:?}"
    );
    assert!(matches!(updates.last(), Some(SupervisedUpdate::Closed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mock_supervisor_unsequenced_frames_trigger_snapshot_refetch() {
    let mock = spawn_mock_daemon(
        "sup_unseq",
        MockScenario::AttachUnsequenced,
        usize::MAX,
    )
    .await;
    let updates = collect_supervised(&mock, "rr_mock").await;

    assert_eq!(mock.get_run_calls.load(Ordering::SeqCst), 1);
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
        "expected unsequenced gap; got {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            SupervisedUpdate::Snapshot(v) if v["run"]["run_id"] == "rr_mock"
        )),
        "expected snapshot after unsequenced reconnect; got {updates:?}"
    );
    let names: Vec<&str> = updates
        .iter()
        .filter_map(|u| match u {
            SupervisedUpdate::Event(ev) => Some(ev.event.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec!["plan", "token", "thinking", "done"]);
    assert!(matches!(updates.last(), Some(SupervisedUpdate::Closed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_ndjson_run_lines_are_versioned_and_end_with_done() {
    let mock = spawn_mock_daemon("ndjson_run", MockScenario::SimpleRun, usize::MAX).await;
    let out = run_mock_cli(&mock, &["--ndjson", "Find inv files"], None).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let lines = parse_ndjson_lines(&stdout);
    assert!(!lines.is_empty());
    assert_eq!(lines.last().unwrap()["event"], "done");
    assert!(event_names(&lines).iter().any(|e| e == "token"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_runs_json_and_ndjson_are_single_objects() {
    let mock = spawn_mock_daemon("runs_single", MockScenario::RunsList, usize::MAX).await;
    for flag in ["--json", "--ndjson"] {
        let out = run_mock_cli(&mock, &["runs", flag], None).await;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{flag} stdout:\n{stdout}\nstderr:\n{stderr}"
        );
        let non_empty: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(non_empty.len(), 1, "{flag} must be one single object: {stdout}");
        let val: Value = serde_json::from_str(non_empty[0]).unwrap();
        assert!(val.get("v").is_none(), "{flag} runs must not be NDJSON: {stdout}");
        assert_eq!(val["runs"][0]["run_id"], "rr_mock");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_attach_gap_instance_reset_and_duplicate_are_visible() {
    // CLI startup health is call 0; supervisor loop 1 is call 1 (inst-1);
    // the reconnect health call is call 2 (inst-2).
    let mock = spawn_mock_daemon("attach_gap", MockScenario::AttachGapReset, 2).await;
    let out = run_mock_cli(
        &mock,
        &["--json", "attach", "rr_mock"],
        None,
    )
    .await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let lines = parse_ndjson_lines(&stdout);
    assert_eq!(
        event_names(&lines),
        vec![
            "plan",
            "plan",
            "reconnecting",
            "instance_reset",
            "snapshot",
            "plan",
            "stream_gap",
            "plan",
            "done",
        ]
    );
    let steps: Vec<u64> = lines
        .iter()
        .filter(|v| v["event"] == "plan")
        .map(|v| v["data"]["step"].as_u64().unwrap())
        .collect();
    assert_eq!(steps, vec![1, 2, 100, 3]);

    let gap = lines.iter().find(|v| v["event"] == "stream_gap").unwrap();
    assert_eq!(gap["data"]["expected_after"], 1);
    assert_eq!(gap["data"]["received_seq"], 3);
    assert_eq!(gap["data"]["missing_count"], 1);

    let reset = lines
        .iter()
        .find(|v| v["event"] == "instance_reset")
        .unwrap();
    assert_eq!(reset["data"]["previous_instance_id"], "inst-1");
    assert_eq!(reset["data"]["current_instance_id"], "inst-2");
    assert_eq!(reset["data"]["previous_last_seq"], 2);

    let snapshot = lines.iter().find(|v| v["event"] == "snapshot").unwrap();
    assert_eq!(snapshot["data"]["run"]["run_id"], "rr_mock");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_attach_unsequenced_gap_and_snapshot_are_visible() {
    let mock = spawn_mock_daemon(
        "attach_unseq",
        MockScenario::AttachUnsequenced,
        usize::MAX,
    )
    .await;
    let out = run_mock_cli(
        &mock,
        &["--json", "attach", "rr_mock"],
        None,
    )
    .await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let lines = parse_ndjson_lines(&stdout);
    assert_eq!(
        event_names(&lines),
        vec![
            "plan",
            "token",
            "thinking",
            "reconnecting",
            "stream_gap",
            "snapshot",
            "done",
        ]
    );
    let gap = lines.iter().find(|v| v["event"] == "stream_gap").unwrap();
    assert_eq!(gap["data"]["expected_after"], 1);
    assert!(gap["data"]["received_seq"].is_null());
    assert!(
        gap["data"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("unsequenced")
    );
    let snapshot = lines.iter().find(|v| v["event"] == "snapshot").unwrap();
    assert_eq!(snapshot["data"]["run"]["run_id"], "rr_mock");
    assert_eq!(
        lines.iter().filter(|v| v["event"] == "plan").count(),
        1,
        "replayed seq=1 must be dropped: {stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_strict_email_denied_in_json_mode_despite_stdin_allow() {
    let mock = spawn_mock_daemon(
        "strict_json",
        approval_spec(
            "strict",
            "email_send",
            json!({
                "kind": "email",
                "to": ["priya@example.local"],
                "subject": "hi",
                "body": "hello",
            }),
        ),
        usize::MAX,
    )
    .await;

    let cfg = mock.cfg_path.clone();
    let url = mock.base_url.clone();
    let tok = mock.token.clone();
    let (code, lines) = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sovereign"))
            .env("SOVEREIGN_CONFIG", &cfg)
            .env("NO_COLOR", "1")
            .args([
                "ring",
                "--connect-only",
                "--url",
                &url,
                "--token",
                &tok,
                "--json",
                "Email my supervisor that the work is finished.",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let mut child_in = child.stdin.take().unwrap();
        let child_out = child.stdout.take().unwrap();
        let reader = BufReader::new(child_out);
        let mut collected: Vec<String> = Vec::new();
        for line_res in reader.lines() {
            let line = line_res.unwrap();
            if line.trim().is_empty() {
                continue;
            }
            collected.push(line.clone());
            if let Ok(val) = serde_json::from_str::<Value>(&line) {
                if val["event"].as_str() == Some("approval_required") {
                    let reply = json!({ "approve": "apr_mock", "allow": true });
                    let _ = writeln!(child_in, "{reply}");
                    let _ = child_in.flush();
                }
            }
        }
        drop(child_in);
        let code = child.wait().unwrap().code();
        (code, collected)
    })
    .await
    .unwrap();

    assert_eq!(code, Some(3), "lines:\n{}", lines.join("\n"));
    let decisions = mock.decisions.lock().unwrap().clone();
    assert_eq!(
        decisions,
        vec![json!({ "id": "apr_mock", "allow": false })],
        "strict approval must post allow:false exactly once and never allow:true"
    );
    let stdout = lines.join("\n");
    let parsed = parse_ndjson_lines(&stdout);
    assert_eq!(parsed.last().unwrap()["event"], "done");
    assert!(
        event_names(&parsed).iter().any(|e| e == "approval_denied"),
        "expected a denial notice: {stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_confirm_denied_without_json_non_tty() {
    let mock = spawn_mock_daemon(
        "confirm_human",
        approval_spec("confirm", "move_files", json!({ "kind": "file_ops" })),
        usize::MAX,
    )
    .await;
    let out = run_mock_cli(
        &mock,
        &["Organize my Downloads into project folders on the Desktop"],
        None,
    )
    .await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "stdout:\n{stdout}");
    assert!(
        stdout.contains("denied (no terminal): move_files"),
        "missing denial line:\n{stdout}"
    );
    assert_eq!(
        mock.decisions.lock().unwrap().clone(),
        vec![json!({ "id": "apr_mock", "allow": false })]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_safe_denied_without_yes_safe_non_tty() {
    let mock = spawn_mock_daemon(
        "safe_human",
        approval_spec(
            "safe",
            "read_document",
            json!({ "reason": "added after untrusted content was read" }),
        ),
        usize::MAX,
    )
    .await;
    let out = run_mock_cli(&mock, &["Read the followup file"], None).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "stdout:\n{stdout}");
    assert!(
        stdout.contains("denied (no terminal): read_document"),
        "missing denial line:\n{stdout}"
    );
    assert_eq!(
        mock.decisions.lock().unwrap().clone(),
        vec![json!({ "id": "apr_mock", "allow": false })]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_escape_injection_sanitized_in_human_output() {
    let mock = spawn_mock_daemon("escape_human", MockScenario::EscapeRun, usize::MAX).await;
    let out = run_mock_cli(&mock, &["Print the found file name"], None).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(!stdout.contains('\u{1b}'), "ESC leaked to stdout:\n{stdout}");
    assert!(
        !stderr.contains('\u{1b}'),
        "ESC leaked to stderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("evil.invalid"),
        "OSC payload leaked:\n{stdout}"
    );
    assert!(
        !stdout.contains('\u{202e}'),
        "bidi override leaked:\n{stdout}"
    );
    assert!(
        stdout.contains("okREDLINKtxt.exe\nsecond  line"),
        "sanitized token text missing:\n{stdout}"
    );
    assert!(
        stdout.contains("DONE  completed"),
        "missing done header:\n{stdout}"
    );
}
