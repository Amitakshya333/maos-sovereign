//! Harness fix Phase 1 API/security tests (L7/L8/L9).
//!
//! - L7: with `[ring] executor = "loop"`, a non-admin caller's loop run must
//!   surface ZERO bytes of restricted content (`CANARY-LOOP-RESTRICTED-991`)
//!   in SSE or run summary, while an admin run can still see it. The loop must
//!   execute through the existing step path so CW-11 ACL stays unchanged.
//! - L8: loop `tool_call` SSE frames keep the `{id, name, arguments}` shape
//!   with every argument leaf masked as `"[REDACTED]"` and zero
//!   `CANARY-ARG-SECRET` bytes anywhere in the stream.
//!   Honest baseline note: today the ring planner path emits `tool_call`
//!   with `arguments: redact_and_cap_value(args, 512)`
//!   (`crates/sovereign-agent/src/ring/executor.rs`) — secret-pattern
//!   redaction only, NOT blanket masking — while the chat path blanket-masks
//!   via `mask_tool_arguments` (`crates/sovereign/src/server.rs`).
//!   L8 therefore fails RED until the loop emission blanket-masks.
//! - L9: `executor = "planner"` routes runs with `route == "planner"`, and
//!   `executor = "bogus"` is rejected cleanly at config load.

use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::build_app_services;
use sovereign_agent::AgentLlm;
use sovereign_kb::vault::{Caller, DocAccess, NewNote, NewUser, VaultDb};
use sovereign_llm::{CompletionOptions, CompletionResponse, TokenUsage};
use sovereign_types::KbDocInput;
use sovereign_types::{ChatMessage, ModelRole, Result as SovResult, ToolCall};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

const CANARY: &str = "CANARY-LOOP-RESTRICTED-991";
const ARG_SECRET: &str = "CANARY-ARG-SECRET-991";

struct ScriptedChatLlm {
    replies: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedChatLlm {
    fn new(replies: Vec<CompletionResponse>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
        }
    }
}

#[async_trait::async_trait]
impl AgentLlm for ScriptedChatLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let resp = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| CompletionResponse {
                content: "Done.".into(),
                tool_calls: Vec::new(),
                model: "fake-harness".into(),
                finish_reason: Some("stop".into()),
                usage: Some(TokenUsage::default()),
            });
        if !resp.content.is_empty() {
            let _ = tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

fn text_reply(content: &str) -> CompletionResponse {
    CompletionResponse {
        content: content.into(),
        tool_calls: Vec::new(),
        model: "fake-harness".into(),
        finish_reason: Some("stop".into()),
        usage: Some(TokenUsage::default()),
    }
}

fn tool_reply(calls: Vec<ToolCall>) -> CompletionResponse {
    CompletionResponse {
        content: String::new(),
        tool_calls: calls,
        model: "fake-harness".into(),
        finish_reason: Some("tool_calls".into()),
        usage: Some(TokenUsage::default()),
    }
}

struct TestServer {
    base: String,
    admin_token: String,
    bob_token: String,
    _root: PathBuf,
    key_cleanup: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_file(&self.key_cleanup);
        let _ = fs::remove_dir_all(&self._root);
    }
}

fn write_harness_cfg(root: &Path, vault_dir: &Path, executor: &str) -> PathBuf {
    let cfg_path = root.join("sovereign.toml");
    let vault_fwd = vault_dir.to_string_lossy().replace('\\', "/");
    fs::write(
        &cfg_path,
        format!(
            r#"[server]
bind_host = "127.0.0.1"
port = 0
data_dir = "./data"
workspace_root = "./ws"
bots_dir = "./bots"

[ring]
enabled = true
executor = "{executor}"
recipes_dir = "./recipes"

[ring.roots]
downloads = "./roots/downloads"
desktop = "./roots/desktop"
documents = "./roots/documents"

[vault]
enabled = true
raw_db = "{vault_fwd}/raw.sqlite"
notes_dir = "{vault_fwd}/notes"
"#
        ),
    )
    .unwrap();
    cfg_path
}

async fn spawn_harness_server(
    label: &str,
    executor: &str,
    llm: Arc<dyn AgentLlm>,
) -> TestServer {
    let root = std::env::temp_dir().join(format!(
        "maos_harness_api_{label}_{}",
        Uuid::new_v4().simple()
    ));
    let data_dir = root.join("data");
    let workspace = root.join("ws");
    let bots_dir = root.join("bots");
    let recipes_dir = root.join("recipes");
    let vault_dir = root.join("vault");
    let downloads = root.join("roots").join("downloads");
    let desktop = root.join("roots").join("desktop");
    let documents = root.join("roots").join("documents");
    for d in [
        &data_dir,
        &workspace,
        &bots_dir,
        &recipes_dir,
        &vault_dir,
        &downloads,
        &desktop,
        &documents,
    ] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Coordinator\"\ndescription = \"Front desk\"\nmodel_role = \"reasoning\"\ntools = [\"kb_search\", \"company_search\", \"write_file\"]\nsystem_prompt = \"Answer safely.\"\n",
    )
    .unwrap();

    let cfg_path = write_harness_cfg(&root, &vault_dir, executor);
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    assert_eq!(
        cfg.ring.executor, executor,
        "spawned config must carry the requested executor"
    );
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let key_cleanup = audit.key_path().to_path_buf();
    audit.append(json!({ "kind": "test_boot" })).unwrap();

    let services = build_app_services(&cfg, audit, Some(llm)).unwrap();
    let admin = Caller::workstation_admin();

    // Seed one internal doc (allowed for everyone) + restricted canary content.
    services
        .kb
        .ingest_scoped_text_as(
            &admin,
            &KbDocInput {
                source_path: "ops/manual.md".into(),
                title: "Ops limit".into(),
                text: "Normal threshold is 82 degrees C.".into(),
                page: Some(1),
                requires_review: false,
            },
            "ops",
            None,
            &DocAccess::new("ops", Vec::new(), "internal").unwrap(),
        )
        .unwrap();
    services
        .kb
        .ingest_scoped_text_as(
            &admin,
            &KbDocInput {
                source_path: "ops/restricted_loop.md".into(),
                title: format!("Secret {CANARY}"),
                text: format!("Restricted formula code {CANARY} classified."),
                page: Some(1),
                requires_review: false,
            },
            "ops",
            None,
            &DocAccess::new("ops", Vec::new(), "restricted").unwrap(),
        )
        .unwrap();

    let vdb = VaultDb::open(cfg.vault.raw_db.clone()).unwrap();
    vdb.insert_note(
        &admin,
        &NewNote {
            path: "ops/secret_loop.md".into(),
            title: format!("Secret {CANARY}"),
            note_kind: "entity".into(),
            date: Some("2026-12-06".into()),
            sha256: "c".repeat(64),
            tags: Vec::new(),
            anomaly_count: 0,
        },
        &DocAccess::new("ops", Vec::new(), "restricted").unwrap(),
    )
    .unwrap();
    vdb.index_note_body(
        "ops/secret_loop.md",
        &format!("Secret {CANARY}"),
        &format!("Restricted formula code {CANARY} classified."),
        &[],
    )
    .unwrap();

    // B1 fixtures: note FILES under cfg.vault.notes_dir (wired into
    // DaemonCompanyVault via with_notes_dir in build_app_services) plus
    // matching vault rows. read_note resolves row -> file via get_note_as.
    let notes_root = vault_dir.join("notes").join("operations");
    fs::create_dir_all(&notes_root).unwrap();
    fs::write(
        notes_root.join("daily_status.md"),
        "Daily status PUBLIC-DAILY-STATUS-OK threshold 82.",
    )
    .unwrap();
    fs::write(
        notes_root.join("restricted_plan.md"),
        format!("Restricted plan {CANARY} classified."),
    )
    .unwrap();
    vdb.insert_note(
        &admin,
        &NewNote {
            path: "operations/daily_status.md".into(),
            title: "Daily status".into(),
            note_kind: "daily".into(),
            date: Some("2026-12-06".into()),
            sha256: "d".repeat(64),
            tags: Vec::new(),
            anomaly_count: 0,
        },
        &DocAccess::new("ops", Vec::new(), "internal").unwrap(),
    )
    .unwrap();
    vdb.index_note_body(
        "operations/daily_status.md",
        "Daily status",
        "Daily status PUBLIC-DAILY-STATUS-OK threshold 82.",
        &[],
    )
    .unwrap();
    vdb.insert_note(
        &admin,
        &NewNote {
            path: "operations/restricted_plan.md".into(),
            title: format!("Restricted plan {CANARY}"),
            note_kind: "entity".into(),
            date: Some("2026-12-06".into()),
            sha256: "e".repeat(64),
            tags: Vec::new(),
            anomaly_count: 0,
        },
        &DocAccess::new("ops", Vec::new(), "restricted").unwrap(),
    )
    .unwrap();
    vdb.index_note_body(
        "operations/restricted_plan.md",
        &format!("Restricted plan {CANARY}"),
        &format!("Restricted plan {CANARY} classified."),
        &[],
    )
    .unwrap();

    let bob_token = "bob-non-admin-token-harness";
    services
        .users
        .add_user(
            &NewUser::new(
                "usr_bob",
                "Bob",
                vec!["ops".into()],
                vec!["internal".into()],
                bob_token,
            )
            .unwrap(),
        )
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let admin_token = generate_session_token();
    let state = build_app_state(cfg, admin_token.clone(), false, addr.port(), services);
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    TestServer {
        base: format!("http://{addr}"),
        admin_token,
        bob_token: bob_token.into(),
        _root: root,
        key_cleanup,
        handle,
    }
}

async fn post_run(client: &reqwest::Client, srv: &TestServer, token: &str, prompt: &str) -> String {
    let resp = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&json!({"prompt": prompt}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED, "POST /api/ring/runs");
    resp.json::<Value>().await.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn get_run_summary(
    client: &reqwest::Client,
    srv: &TestServer,
    token: &str,
    run_id: &str,
) -> Value {
    let body: Value = client
        .get(format!("{}/api/ring/runs/{run_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["run"].clone()
}

async fn wait_terminal(
    client: &reqwest::Client,
    srv: &TestServer,
    token: &str,
    run_id: &str,
) -> Value {
    for _ in 0..250 {
        let summary = get_run_summary(client, srv, token, run_id).await;
        let status = summary["status"].as_str().unwrap_or("");
        if matches!(
            status,
            "completed" | "failed" | "cancelled" | "partial" | "interrupted"
        ) {
            return summary;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    panic!("run {run_id} did not reach a terminal state");
}

/// Drain the run event stream (replay from seq 0) until it closes or a
/// bounded timeout elapses; returns the raw SSE bytes as text.
async fn collect_sse(client: &reqwest::Client, srv: &TestServer, token: &str, run_id: &str) -> String {
    let resp = client
        .get(format!("{}/api/ring/runs/{run_id}/events?after=0", srv.base))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "GET run events");
    let mut resp = resp;
    let mut body = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            break;
        }
        match tokio::time::timeout(remain, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => body.push_str(&String::from_utf8_lossy(&chunk)),
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => break,
        }
    }
    body
}

/// Parse SSE text into `(event_name, data_json)` frames.
fn parse_sse_frames(body: &str) -> Vec<(String, Value)> {
    let mut frames = Vec::new();
    for block in body.split("\n\n") {
        let mut event_name = String::new();
        let mut data = String::new();
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("event:") {
                event_name = rest.trim().to_owned();
            } else if let Some(rest) = line.strip_prefix("data:") {
                data.push_str(rest.trim());
            }
        }
        if !data.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&data) {
                frames.push((event_name, v));
            }
        }
    }
    frames
}

fn leaf_values(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| leaf_values(i, out)),
        Value::Object(map) => map.values().for_each(|i| leaf_values(i, out)),
        other => out.push(other.clone()),
    }
}

#[tokio::test]
async fn l7_loop_non_admin_zero_canary_admin_public_work() {
    let llm = Arc::new(ScriptedChatLlm::new(vec![
        // Bob loop: try both gated search tools, then finish.
        tool_reply(vec![ToolCall {
            id: "tc_bob1".into(),
            name: "kb_search".into(),
            arguments: json!({"query": format!("{CANARY} formula")}),
        }]),
        tool_reply(vec![ToolCall {
            id: "tc_bob2".into(),
            name: "company_search".into(),
            arguments: json!({"query": CANARY}),
        }]),
        text_reply("Loop complete without restricted content."),
        // Admin loop: same restricted probe must succeed.
        tool_reply(vec![ToolCall {
            id: "tc_adm1".into(),
            name: "kb_search".into(),
            arguments: json!({"query": format!("{CANARY} formula")}),
        }]),
        text_reply("Admin loop complete."),
    ]));
    let srv = spawn_harness_server("l7", "loop", llm).await;
    let client = reqwest::Client::new();

    // Non-admin loop run: zero canary bytes in summary AND raw SSE.
    let bob_run = post_run(&client, &srv, &srv.bob_token, "Search for the restricted formula").await;
    let bob_summary = wait_terminal(&client, &srv, &srv.bob_token, &bob_run).await;
    let bob_sse = collect_sse(&client, &srv, &srv.bob_token, &bob_run).await;
    assert!(
        !bob_summary.to_string().contains(CANARY),
        "L7: non-admin run summary leaked restricted content: {bob_summary}"
    );
    assert!(
        !bob_sse.contains(CANARY),
        "L7: non-admin loop SSE leaked restricted content: {bob_sse}"
    );
    // The loop really executed (native tool_call emitted) and completed —
    // these are what fail RED while only the planner route exists.
    let bob_frames = parse_sse_frames(&bob_sse);
    assert!(
        bob_frames.iter().any(|(ev, _)| ev == "tool_call"),
        "L7: expected a loop tool_call SSE frame for non-admin run: {bob_sse}"
    );
    assert_eq!(
        bob_summary["status"].as_str(),
        Some("completed"),
        "L7: non-admin loop run should complete: {bob_summary}"
    );

    // Admin control: restricted content IS visible to admin (gate is
    // caller-based, not blanket suppression).
    let adm_run = post_run(&client, &srv, &srv.admin_token, "Search for the restricted formula").await;
    let adm_summary = wait_terminal(&client, &srv, &srv.admin_token, &adm_run).await;
    let adm_sse = collect_sse(&client, &srv, &srv.admin_token, &adm_run).await;
    assert_eq!(
        adm_summary["status"].as_str(),
        Some("completed"),
        "L7: admin loop run should complete: {adm_summary}"
    );
    assert!(
        adm_sse.contains(CANARY),
        "L7: admin positive control missing restricted content in SSE: {adm_sse}"
    );
}

#[tokio::test]
async fn l8_loop_sse_tool_call_shape_and_arg_redaction() {
    let llm = Arc::new(ScriptedChatLlm::new(vec![
        tool_reply(vec![ToolCall {
            id: "tc_l8".into(),
            name: "kb_search".into(),
            arguments: json!({
                "query": ARG_SECRET,
                "filters": {"tag": ARG_SECRET},
                "top_k": 3,
            }),
        }]),
        text_reply("done"),
    ]));
    let srv = spawn_harness_server("l8", "loop", llm).await;
    let client = reqwest::Client::new();

    let run_id = post_run(&client, &srv, &srv.admin_token, "Search knowledge base").await;
    let summary = wait_terminal(&client, &srv, &srv.admin_token, &run_id).await;
    let sse = collect_sse(&client, &srv, &srv.admin_token, &run_id).await;

    assert!(
        !sse.contains(ARG_SECRET),
        "L8: raw SSE leaked argument secret bytes: {sse}"
    );
    assert_eq!(
        summary["status"].as_str(),
        Some("completed"),
        "L8: loop run should complete: {summary}"
    );

    let frames = parse_sse_frames(&sse);
    let (_, call) = frames
        .iter()
        .find(|(ev, _)| ev == "tool_call")
        .unwrap_or_else(|| panic!("L8: expected a tool_call SSE frame: {sse}"));
    assert!(
        call["id"].as_str().is_some_and(|s| !s.is_empty()),
        "L8: tool_call frame must carry non-empty id: {call}"
    );
    assert_eq!(
        call["name"].as_str(),
        Some("kb_search"),
        "L8: tool_call frame must carry name: {call}"
    );
    let mut leaves = Vec::new();
    leaf_values(&call["arguments"], &mut leaves);
    assert!(
        !leaves.is_empty(),
        "L8: tool_call arguments must be present: {call}"
    );
    for leaf in &leaves {
        assert_eq!(
            leaf.as_str(),
            Some("[REDACTED]"),
            "L8: every argument leaf must be \"[REDACTED]\", got {leaf} in {call}"
        );
    }
    // Untouched neighbors: tool_result still emitted after the call.
    assert!(
        frames.iter().any(|(ev, _)| ev == "tool_result"),
        "L8: expected a tool_result SSE frame: {sse}"
    );
}

#[tokio::test]
async fn l9_planner_switch_back_and_bogus_executor_rejected() {
    // (a) planner route stamps route_kind="planner" on the run summary.
    let llm = Arc::new(ScriptedChatLlm::new(vec![
        text_reply(r#"{"steps":[]}"#),
        text_reply("planner turn done"),
    ]));
    let srv = spawn_harness_server("l9", "planner", llm).await;
    let client = reqwest::Client::new();
    // A listed external destination deterministically routes to the planner
    // family (router.rs has_external_destination -> Route::Planner), which
    // stamps route_kind="planner" before any planning call.
    let run_id = post_run(
        &client,
        &srv,
        &srv.admin_token,
        "Upload the threshold summary to SharePoint",
    )
    .await;
    let mut route = Value::Null;
    for _ in 0..100 {
        let summary = get_run_summary(&client, &srv, &srv.admin_token, &run_id).await;
        route = summary["route"].clone();
        if !route.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        route.as_str(),
        Some("planner"),
        "L9: planner run must route with route_kind=\"planner\", got {route}"
    );

    // (b) executor = "bogus" is rejected cleanly at config load (startup).
    let root = std::env::temp_dir().join(format!(
        "maos_harness_bogus_{}",
        Uuid::new_v4().simple()
    ));
    let data_dir = root.join("data");
    let vault_dir = root.join("vault");
    for d in [&data_dir, &vault_dir] {
        fs::create_dir_all(d).unwrap();
    }
    let cfg_path = write_harness_cfg(&root, &vault_dir, "bogus");
    let err = SovereignConfig::load(Some(&cfg_path), Some(&data_dir))
        .expect_err("L9: executor=\"bogus\" must be rejected at config load");
    let msg = err.to_string();
    assert!(
        msg.contains("executor") && msg.contains("bogus"),
        "L9: load error must name the invalid executor, got: {msg}"
    );
    let _ = fs::remove_dir_all(&root);
}

fn tool_result_for<'a>(frames: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    frames
        .iter()
        .find(|(ev, data)| ev == "tool_result" && data["name"].as_str() == Some(name))
        .map(|(_, data)| data)
}

/// B1 (RC4): `read_note` Ring tool — cleared caller gets the note body,
/// restricted note for a non-cleared caller returns a generic not-found
/// with zero existence/canary leak. Backend (`DaemonCompanyVault::read_note`
/// via `get_note_as` with the Caller) already exists; RED until a
/// `read_note` RingToolSpec is registered for the loop.
#[tokio::test]
async fn b1_read_note_acl_cleared_returns_note_restricted_returns_not_found() {
    let llm = Arc::new(ScriptedChatLlm::new(vec![
        // Subcase A — bob reads restricted note.
        tool_reply(vec![ToolCall {
            id: "tc_b1_r".into(),
            name: "read_note".into(),
            arguments: json!({"path": "operations/restricted_plan.md"}),
        }]),
        text_reply("Not found."),
        // The loop asks once for another route; the note stays hidden.
        text_reply("Not found."),
        // Subcase B — bob reads cleared internal note.
        tool_reply(vec![ToolCall {
            id: "tc_b1_p".into(),
            name: "read_note".into(),
            arguments: json!({"path": "operations/daily_status.md"}),
        }]),
        text_reply("Done"),
        // Subcase C — admin reads restricted note.
        tool_reply(vec![ToolCall {
            id: "tc_b1_a".into(),
            name: "read_note".into(),
            arguments: json!({"path": "operations/restricted_plan.md"}),
        }]),
        text_reply("Done"),
    ]));
    let srv = spawn_harness_server("b1", "loop", llm).await;
    let client = reqwest::Client::new();

    // Subcase A: non-admin bob + restricted note -> generic not-found,
    // zero CANARY bytes, no existence leak.
    // Prompts carry the planner-family trigger ("search … vault",
    // router.rs knowledge_search_re): under executor="loop" the native
    // loop only engages on the Planner route, so prompts must classify
    // there to reach tool dispatch (bare chat-family prompts never do).
    let run_a = post_run(
        &client,
        &srv,
        &srv.bob_token,
        "Search the vault for and read the restricted plan note",
    )
    .await;
    let summary_a = wait_terminal(&client, &srv, &srv.bob_token, &run_a).await;
    let sse_a = collect_sse(&client, &srv, &srv.bob_token, &run_a).await;
    assert!(
        !sse_a.contains(CANARY),
        "B1-A: non-admin SSE leaked restricted canary: {sse_a}"
    );
    let frames_a = parse_sse_frames(&sse_a);
    assert!(
        frames_a
            .iter()
            .any(|(ev, d)| ev == "tool_call" && d["name"].as_str() == Some("read_note")),
        "B1-A: expected a read_note tool_call frame: {sse_a}"
    );
    let result_a = tool_result_for(&frames_a, "read_note")
        .unwrap_or_else(|| panic!("B1-A: expected a read_note tool_result frame: {sse_a}"));
    assert_eq!(
        result_a["ok"].as_bool(),
        Some(false),
        "B1-A: restricted read_note must fail not-found, got: {result_a}"
    );
    let err_text_a = format!(
        "{} {}",
        result_a["error"].as_str().unwrap_or(""),
        result_a["output"]
    )
    .to_ascii_lowercase();
    assert!(
        err_text_a.contains("not found"),
        "B1-A: restricted read_note must return a generic not-found (no existence leak), got: {result_a}"
    );
    assert_eq!(
        summary_a["status"].as_str(),
        Some("partial"),
        "B1-A: run ends partial cleanly after unrecovered not-found: {summary_a}"
    );

    // Subcase B: cleared bob + internal note -> ok with body marker.
    let run_b = post_run(
        &client,
        &srv,
        &srv.bob_token,
        "Search the vault for and read the daily status note",
    )
    .await;
    let summary_b = wait_terminal(&client, &srv, &srv.bob_token, &run_b).await;
    let sse_b = collect_sse(&client, &srv, &srv.bob_token, &run_b).await;
    let frames_b = parse_sse_frames(&sse_b);
    let result_b = tool_result_for(&frames_b, "read_note")
        .unwrap_or_else(|| panic!("B1-B: expected a read_note tool_result frame: {sse_b}"));
    assert_eq!(
        result_b["ok"].as_bool(),
        Some(true),
        "B1-B: cleared read_note must succeed, got: {result_b}"
    );
    assert!(
        result_b["output"].to_string().contains("PUBLIC-DAILY-STATUS-OK"),
        "B1-B: cleared read_note output must contain the note body marker, got: {result_b}"
    );
    assert_eq!(
        summary_b["status"].as_str(),
        Some("completed"),
        "B1-B: run should complete: {summary_b}"
    );

    // Subcase C: admin + restricted note -> ok with canary body.
    let run_c = post_run(
        &client,
        &srv,
        &srv.admin_token,
        "Search the vault for and read the restricted plan note",
    )
    .await;
    let summary_c = wait_terminal(&client, &srv, &srv.admin_token, &run_c).await;
    let sse_c = collect_sse(&client, &srv, &srv.admin_token, &run_c).await;
    let frames_c = parse_sse_frames(&sse_c);
    let result_c = tool_result_for(&frames_c, "read_note")
        .unwrap_or_else(|| panic!("B1-C: expected a read_note tool_result frame: {sse_c}"));
    assert_eq!(
        result_c["ok"].as_bool(),
        Some(true),
        "B1-C: admin read_note on restricted note must succeed, got: {result_c}"
    );
    assert!(
        result_c["output"].to_string().contains(CANARY),
        "B1-C: admin read_note output must contain the restricted body, got: {result_c}"
    );
    assert_eq!(
        summary_c["status"].as_str(),
        Some("completed"),
        "B1-C: run should complete: {summary_c}"
    );
}

/// Phase 3 S1: A Ring/Chat session without Code mode must perform 0 model swaps on an 8 GB GPU
/// (even when Specialist/`engineer` or `"python formula"` appears), and an explicit model swap logs
/// `previous -> next` with the caller without subsequent Auto runs swapping back.
#[tokio::test(flavor = "current_thread")]
async fn s1_ring_session_without_code_mode_does_zero_swaps() {
    use sovereign_llm::{
        log_model_swap, GpuCoordinator, LlmBackend, ModelEntry, ModelRegistry, ResidentModelInfo,
        StreamChunk, VramProbe, VramSnapshot,
    };

    struct FixedVramProbe(VramSnapshot);
    #[async_trait::async_trait]
    impl VramProbe for FixedVramProbe {
        async fn snapshot(&self) -> Option<VramSnapshot> {
            Some(self.0)
        }
    }

    struct TracingCapture(Arc<Mutex<Vec<String>>>);
    struct Visitor(String);
    impl tracing::field::Visit for Visitor {
        fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            self.0.push_str(&format!("{}={:?}", f.name(), v));
        }
        fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            self.0.push_str(&format!("{}={}", f.name(), v));
        }
    }
    impl tracing::Subscriber for TracingCapture {
        fn enabled(&self, _m: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _s: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _s: &tracing::span::Id, _v: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _s: &tracing::span::Id, _f: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut vis = Visitor(String::new());
            event.record(&mut vis);
            self.0.lock().unwrap().push(vis.0);
        }
        fn enter(&self, _s: &tracing::span::Id) {}
        fn exit(&self, _s: &tracing::span::Id) {}
    }

    struct FakeSupervisor {
        resident: Mutex<Option<ResidentModelInfo>>,
        events: Mutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl LlmBackend for FakeSupervisor {
        async fn ensure_loaded(&self, model: &ModelEntry) -> SovResult<()> {
            self.ensure_loaded_with_caller(model, None).await
        }
        async fn ensure_loaded_with_caller(
            &self,
            model: &ModelEntry,
            caller: Option<&str>,
        ) -> SovResult<()> {
            let mut guard = self.resident.lock().unwrap();
            if let Some(ref prev) = *guard {
                if prev.model_id != model.id {
                    log_model_swap(&prev.model_id, &model.id, caller);
                    let mut ev = self.events.lock().unwrap();
                    ev.push(format!("stop:{}", prev.model_id));
                    ev.push(format!("start:{}", model.id));
                }
            } else {
                self.events.lock().unwrap().push(format!("start:{}", model.id));
            }
            *guard = Some(ResidentModelInfo {
                model_id: model.id.clone(),
                role: model.role,
            });
            Ok(())
        }
        async fn complete(
            &self,
            model: &ModelEntry,
            _messages: &[ChatMessage],
            opts: &CompletionOptions,
        ) -> SovResult<CompletionResponse> {
            self.ensure_loaded_with_caller(model, opts.caller.as_deref())
                .await?;
            self.events
                .lock()
                .unwrap()
                .push(format!("run:{}", model.id));
            Ok(CompletionResponse {
                content: format!("Completed on {}", model.id),
                tool_calls: Vec::new(),
                model: model.id.clone(),
                finish_reason: Some("stop".to_owned()),
                usage: Some(TokenUsage {
                    prompt_tokens: 40,
                    completion_tokens: 12,
                }),
            })
        }
        async fn stream_complete(
            &self,
            model: &ModelEntry,
            messages: &[ChatMessage],
            opts: &CompletionOptions,
            tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> SovResult<CompletionResponse> {
            let resp = self.complete(model, messages, opts).await?;
            if let Some(sender) = tx {
                let _ = sender.send(StreamChunk::Token(resp.content.clone()));
                let _ = sender.send(StreamChunk::Done(resp.clone()));
            }
            Ok(resp)
        }
        async fn unload(&self) -> SovResult<()> {
            *self.resident.lock().unwrap() = None;
            Ok(())
        }
        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            self.resident.lock().unwrap().clone()
        }
    }

    let logs = Arc::new(Mutex::new(Vec::new()));
    let _sub = tracing::subscriber::set_default(TracingCapture(Arc::clone(&logs)));

    let root = std::env::temp_dir().join(format!("maos_s1_{}", Uuid::new_v4().simple()));
    let data_dir = root.join("data");
    let workspace = root.join("ws");
    let bots_dir = root.join("bots");
    let recipes_dir = root.join("recipes");
    let vault_dir = root.join("vault");
    let downloads = root.join("roots").join("downloads");
    let desktop = root.join("roots").join("desktop");
    let documents = root.join("roots").join("documents");
    for d in [
        &data_dir,
        &workspace,
        &bots_dir,
        &recipes_dir,
        &vault_dir,
        &downloads,
        &desktop,
        &documents,
    ] {
        fs::create_dir_all(d).unwrap();
    }
    let reasoning_file = root.join("qwen2.5-7b-instruct.gguf");
    let coder_file = root.join("qwen2.5-coder-7b.gguf");
    fs::write(&reasoning_file, b"r").unwrap();
    fs::write(&coder_file, b"c").unwrap();

    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Coordinator\"\ndescription = \"Front desk\"\nmodel_role = \"reasoning\"\ntools = [\"kb_search\"]\nsystem_prompt = \"Answer.\"\n",
    )
    .unwrap();
    fs::write(
        bots_dir.join("engineer.toml"),
        "id = \"engineer\"\nname = \"Specialist\"\ndescription = \"Code bot\"\nmodel_role = \"code\"\ntools = [\"kb_search\"]\nsystem_prompt = \"Inspect.\"\n",
    )
    .unwrap();

    let cfg_path = write_harness_cfg(&root, &vault_dir, "loop");
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let key_cleanup = audit.key_path().to_path_buf();

    let backend = Arc::new(FakeSupervisor {
        resident: Mutex::new(None),
        events: Mutex::new(Vec::new()),
    });
    let registry = ModelRegistry {
        reasoning: Some(ModelEntry {
            id: "qwen2.5-7b-instruct".into(),
            role: ModelRole::Reasoning,
            model_path: reasoning_file,
            size_bytes: Some(4_683_074_240),
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        code: Some(ModelEntry {
            id: "qwen2.5-coder-7b".into(),
            role: ModelRole::Code,
            model_path: coder_file,
            size_bytes: Some(4_683_073_536),
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        vision: None,
        extra: Vec::new(),
    };
    let gpu = GpuCoordinator::new_with_vram(
        registry,
        Arc::clone(&backend) as Arc<dyn LlmBackend>,
        16_384,
        Arc::new(FixedVramProbe(VramSnapshot {
            used_mb: 500,
            total_mb: 8192,
        })),
    );
    let llm: Arc<dyn AgentLlm> =
        Arc::new(sovereign_agent::CoordinatorAgentLlm::new(Arc::clone(&gpu)));
    let mut services = build_app_services(&cfg, audit, Some(llm)).unwrap();
    services.gpu = Some(Arc::clone(&gpu));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let admin_token = generate_session_token();
    let state = build_app_state(cfg, admin_token.clone(), false, addr.port(), services);
    let router = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let srv = TestServer {
        base: format!("http://{addr}"),
        admin_token: admin_token.clone(),
        bob_token: String::new(),
        _root: root,
        key_cleanup,
        handle,
    };
    let client = reqwest::Client::new();

    // 1. Ring run (planner/loop prompt) + Chat turn to `engineer` ("python formula"), no Code mode.
    let run1 = post_run(
        &client,
        &srv,
        &admin_token,
        "Search the vault for ops manual",
    )
    .await;
    let _ = wait_terminal(&client, &srv, &admin_token, &run1).await;

    let chat_resp = client
        .post(format!("{}/api/chat", srv.base))
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .json(&json!({
            "bot": "engineer",
            "message": "Check the python formula in ops manual"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let _ = chat_resp.text().await.unwrap();

    let run2 = post_run(
        &client,
        &srv,
        &admin_token,
        "List files in documents root",
    )
    .await;
    let _ = wait_terminal(&client, &srv, &admin_token, &run2).await;

    let stop_count_before_explicit = backend
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.starts_with("stop:"))
        .count();
    assert_eq!(
        stop_count_before_explicit, 0,
        "Ring/Chat session without Code mode must perform 0 swaps, got: {:?}",
        backend.events.lock().unwrap()
    );

    // 2. Explicit model load swaps once and logs previous -> next with caller; subsequent Ring stays.
    let load_resp = client
        .post(format!("{}/api/models/load", srv.base))
        .header(AUTHORIZATION, format!("Bearer {admin_token}"))
        .json(&json!({ "model_id": "qwen2.5-coder-7b" }))
        .send()
        .await
        .unwrap();
    assert_eq!(load_resp.status(), StatusCode::OK);

    let run3 = post_run(
        &client,
        &srv,
        &admin_token,
        "Search the vault for ops manual again",
    )
    .await;
    let _ = wait_terminal(&client, &srv, &admin_token, &run3).await;

    let stop_count_after_explicit = backend
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.starts_with("stop:"))
        .count();
    assert_eq!(
        stop_count_after_explicit, 1,
        "Only explicit load_model may swap; follow-up Ring must do 0 swaps back: {:?}",
        backend.events.lock().unwrap()
    );

    let captured = logs.lock().unwrap().join("\n");
    assert!(
        captured.contains("qwen2.5-7b-instruct -> qwen2.5-coder-7b")
            && captured.contains("api:models_load"),
        "expected logged `previous -> next` swap with caller, got:\n{captured}"
    );
    gpu.shutdown().await;
}
