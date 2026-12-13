// Phase 1 loop contract tests (RED: `RingExecutorMode::Loop` is configured but
// not implemented yet — every test below must FAIL on current code and pass
// once the one-tool-per-turn loop route lands).
//
// Only public harness APIs are used: scripted `AgentLlm` turns return native
// `ToolCall`s or prose, exactly as the future loop will consume them.

use async_trait::async_trait;
use serde_json::{json, Value};
use sovereign_agent::ring::{
    AutoApprove, LocalFileHost, PlainTextExtractor, RingBotPersona, RingEvent, RingExecutorMode,
    RingRoots, RingRuntime, RingRuntimeConfig, RingStore, RunMode, StartRun,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{
    ChatMessage, ChatRole, ModelRole, Result as SovResult, SovereignError, ToolCall,
};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// One scripted model turn: native tool call(s), a prose answer, or an LLM
/// transport failure (malformed-JSON simulation for L3).
#[derive(Debug, Clone)]
enum LoopTurn {
    Tools(Vec<ToolCall>),
    Prose(String),
    LlmError(String),
}

#[derive(Debug, Clone)]
struct LoopCall {
    tools_offered: Vec<String>,
    has_json_schema: bool,
    transcript: String,
}

fn render_message(m: &ChatMessage) -> String {
    let role = match m.role {
        ChatRole::System => "System",
        ChatRole::User => "User",
        ChatRole::Assistant => "Assistant",
        ChatRole::Tool => "Tool",
    };
    let mut s = format!(
        "{role}:{}",
        m.content.chars().take(200).collect::<String>()
    );
    for tc in &m.tool_calls {
        s.push_str(&format!(
            " [tool:{} {}]",
            tc.name,
            tc.arguments.to_string().chars().take(200).collect::<String>()
        ));
    }
    s
}

struct LoopScriptedLlm {
    turns: Mutex<VecDeque<LoopTurn>>,
    calls: Mutex<Vec<LoopCall>>,
}

impl LoopScriptedLlm {
    fn new(turns: Vec<LoopTurn>) -> Self {
        Self {
            turns: Mutex::new(VecDeque::from(turns)),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<LoopCall> {
        self.calls.lock().unwrap().clone()
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

fn tool_call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

#[async_trait]
impl AgentLlm for LoopScriptedLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let transcript = messages
            .iter()
            .map(render_message)
            .collect::<Vec<_>>()
            .join("\n");
        // Loop contract: native tool definitions, never constrained JSON.
        let offered: Vec<String> =
            opts.tools.iter().map(|t| t.function.name.clone()).collect();
        self.calls.lock().unwrap().push(LoopCall {
            tools_offered: offered,
            has_json_schema: opts.json_schema.is_some(),
            transcript,
        });
        match self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(LoopTurn::Prose("Done.".to_owned()))
        {
            LoopTurn::Tools(calls) => Ok(CompletionResponse {
                content: String::new(),
                tool_calls: calls,
                model: "loop-7b".to_owned(),
                finish_reason: Some("tool_calls".to_owned()),
                usage: None,
            }),
            LoopTurn::Prose(text) => {
                let _ = delta_tx.send(text.clone());
                Ok(CompletionResponse {
                    content: text,
                    tool_calls: Vec::new(),
                    model: "loop-7b".to_owned(),
                    finish_reason: Some("stop".to_owned()),
                    usage: None,
                })
            }
            LoopTurn::LlmError(msg) => Err(SovereignError::InvalidInput(msg)),
        }
    }
}

struct LoopEnv {
    root: PathBuf,
    desktop: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
}

impl LoopEnv {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("maos_harness_loop_{name}_{}", Uuid::new_v4().simple()));
        let desktop = root.join("desktop");
        let downloads = root.join("downloads");
        let documents = root.join("documents");
        let workspace = root.join("workspace");
        let data_dir = root.join("data");
        let quarantine = data_dir.join("ring").join("quarantine");
        for d in [&desktop, &downloads, &documents, &workspace, &quarantine] {
            fs::create_dir_all(d).unwrap();
        }
        Self {
            root,
            desktop,
            downloads,
            documents,
            workspace,
            data_dir,
            quarantine,
        }
    }

    fn roots(&self) -> RingRoots {
        let mut map = std::collections::BTreeMap::new();
        map.insert(
            "desktop".into(),
            self.desktop.to_string_lossy().into_owned(),
        );
        map.insert(
            "downloads".into(),
            self.downloads.to_string_lossy().into_owned(),
        );
        map.insert(
            "documents".into(),
            self.documents.to_string_lossy().into_owned(),
        );
        RingRoots::from_config(&map, &self.workspace, std::slice::from_ref(&self.data_dir)).unwrap()
    }

    fn host(&self) -> Arc<LocalFileHost> {
        Arc::new(LocalFileHost::new(self.roots(), self.quarantine.clone()))
    }

    fn store(&self) -> Arc<RingStore> {
        Arc::new(RingStore::open(self.data_dir.join("ring").join("ring.sqlite")).unwrap())
    }
}

impl Drop for LoopEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct MemAuditSink {
    events: Mutex<Vec<Value>>,
}

impl MemAuditSink {
    fn has_kind(&self, kind: &str) -> bool {
        self.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.get("kind").and_then(|v| v.as_str()) == Some(kind))
    }
}

impl AgentAuditSink for MemAuditSink {
    fn record_event(&self, payload: Value) -> SovResult<u64> {
        let mut guard = self.events.lock().unwrap();
        guard.push(payload);
        Ok(guard.len() as u64)
    }
}

fn loop_personas() -> Vec<RingBotPersona> {
    vec![
        RingBotPersona {
            id: "lead".to_owned(),
            name: "Ring Lead".to_owned(),
            description: "Lead".to_owned(),
            system_prompt: "You are Ring Lead.".to_owned(),
            ring_tools: Vec::new(),
            ..Default::default()
        },
        RingBotPersona {
            id: "analyst".to_owned(),
            name: "Plant Analyst".to_owned(),
            description: "Analyzes files".to_owned(),
            system_prompt: "You are Plant Analyst.".to_owned(),
            ring_tools: vec![
                "list_dir".to_owned(),
                "search_files".to_owned(),
                "read_document".to_owned(),
                "move_files".to_owned(),
            ],
            ..Default::default()
        },
    ]
}

fn make_loop_runtime(
    env: &LoopEnv,
    llm: Arc<dyn AgentLlm>,
    approvals: Arc<ApprovalHub>,
    audit: Arc<MemAuditSink>,
) -> Arc<RingRuntime> {
    Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            Vec::new(),
            llm,
            approvals,
            audit,
            RingRuntimeConfig {
                executor: RingExecutorMode::Loop,
                approval_timeout_secs: 15,
                ..RingRuntimeConfig::default()
            },
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_personas(loop_personas()),
    )
}

fn loop_req(prompt: &str) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        attachments: Vec::new(),
        mode: RunMode::Run,
        auto_approve: AutoApprove::None,
        user_id: "local:test".to_owned(),
        client: "cli".to_owned(),
        thread_id: None,
        ..StartRun::default()
    }
}

async fn collect_until_done(rt: &Arc<RingRuntime>, run_id: &str) -> Vec<RingEvent> {
    tokio::time::timeout(Duration::from_secs(45), async {
        let mut rx = rt.subscribe(run_id, 0).unwrap();
        let mut out = Vec::new();
        while let Some(ev) = rx.recv().await {
            let terminal = ev.event == "done" || ev.event == "error";
            out.push(ev);
            if terminal {
                break;
            }
        }
        out
    })
    .await
    .expect("run did not terminate within 45s")
}

async fn collect_with_approvals(
    rt: &Arc<RingRuntime>,
    run_id: &str,
    allow: bool,
) -> Vec<RingEvent> {
    tokio::time::timeout(Duration::from_secs(60), async {
        let mut rx = rt.subscribe(run_id, 0).unwrap();
        let mut out = Vec::new();
        while let Some(ev) = rx.recv().await {
            if ev.event == "approval_required" {
                if let Some(id) = ev.data.get("id").and_then(|v| v.as_str()) {
                    let _ = rt.approvals.resolve(id, allow);
                }
            }
            let terminal = ev.event == "done" || ev.event == "error";
            out.push(ev);
            if terminal {
                break;
            }
        }
        out
    })
    .await
    .expect("run did not terminate within 60s")
}

fn done_status(events: &[RingEvent]) -> String {
    events
        .iter()
        .find(|e| e.event == "done")
        .and_then(|e| e.data.get("status"))
        .and_then(|v| v.as_str())
        .unwrap_or("<no-done>")
        .to_owned()
}

fn terminal_text(events: &[RingEvent]) -> String {
    let mut parts = Vec::new();
    for e in events {
        if e.event == "done" {
            if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
                parts.push(s.to_owned());
            }
        }
        if e.event == "error" {
            for k in ["message", "error"] {
                if let Some(s) = e.data.get(k).and_then(|v| v.as_str()) {
                    parts.push(s.to_owned());
                }
            }
        }
    }
    parts.join(" | ")
}

fn tool_results(events: &[RingEvent]) -> Vec<&Value> {
    events
        .iter()
        .filter(|e| e.event == "tool_result")
        .map(|e| &e.data)
        .collect()
}

fn step_results(events: &[RingEvent]) -> Vec<&Value> {
    events
        .iter()
        .filter(|e| e.event == "step_result")
        .map(|e| &e.data)
        .collect()
}

#[tokio::test]
async fn l1_single_tool_success_two_llm_calls() {
    let env = LoopEnv::new("l1");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "downloads:/"}),
        )]),
        LoopTurn::Prose("Downloads contains a.txt.".to_owned()),
    ]));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Downloads folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    // Exactly one tool turn + one prose turn; verified prose would be a 3rd.
    assert_eq!(llm.call_count(), 2, "expected 2 LLM calls");
    // Loop contract: native tool definitions on every call, never
    // constrained-JSON schema planning.
    assert!(
        llm.calls().iter().all(|c| !c.has_json_schema),
        "loop must not use json_schema planning"
    );
    assert!(
        llm.calls().iter().all(|c| !c.tools_offered.is_empty()),
        "loop must offer native tools"
    );
    assert!(
        tool_results(&events)
            .iter()
            .any(|d| d.get("ok") == Some(&json!(true))),
        "expected an ok:true tool_result, events={events:?}"
    );
}

#[tokio::test]
async fn l2_validator_error_self_correction_completes() {
    let env = LoopEnv::new("l2");
    fs::write(env.documents.join("notes.md"), b"remember milk").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "documents:/notes.md"}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "tc2",
            "list_dir",
            json!({"path": "documents:/"}),
        )]),
        LoopTurn::Prose("Documents contains notes.md.".to_owned()),
    ]));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Documents folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert_eq!(llm.call_count(), 3, "expected 3 LLM calls");
    let results = tool_results(&events);
    let first_bad = results.iter().any(|d| {
        d.get("ok") == Some(&json!(false))
            && d.to_string().contains("did you mean 'documents:/'")
    });
    assert!(first_bad, "validator error must reach the model, events={events:?}");
    assert!(
        results.iter().any(|d| d.get("ok") == Some(&json!(true))),
        "corrected call must succeed, events={events:?}"
    );
}

#[tokio::test]
async fn l3_malformed_tool_json_retries_once_then_stops_cleanly() {
    // Subcase A: one malformed turn -> parse error shown -> valid call -> prose.
    let env = LoopEnv::new("l3a");
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::LlmError(
            "invalid JSON arguments for tool list_dir: unexpected character".to_owned(),
        ),
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "documents:/"}),
        )]),
        LoopTurn::Prose("All good.".to_owned()),
    ]));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Documents folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert_eq!(llm.call_count(), 3, "one retry then clean calls");
    assert!(
        llm.calls()
            .get(1)
            .map(|c| c.transcript.contains("invalid JSON"))
            .unwrap_or(false),
        "parse error must be fed back to the model"
    );

    // Subcase B: two malformed turns in a row -> clean end, no empty-args call.
    let env_b = LoopEnv::new("l3b");
    let llm_b = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::LlmError(
            "invalid JSON arguments for tool list_dir: unexpected character".to_owned(),
        ),
        LoopTurn::LlmError(
            "invalid JSON arguments for tool list_dir: trailing comma".to_owned(),
        ),
    ]));
    let rt_b = make_loop_runtime(
        &env_b,
        llm_b.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid_b = rt_b
        .start_run(loop_req("List the files in the Documents folder"))
        .expect("start_run");
    let events_b = collect_until_done(&rt_b, &rid_b).await;
    assert_eq!(llm_b.call_count(), 2, "exactly one retry, then stop");
    assert!(
        terminal_text(&events_b).contains("invalid JSON arguments for tool list_dir"),
        "parse error must surface, events={events_b:?}"
    );
    for ev in events_b.iter().filter(|e| e.event == "tool_call") {
        let args = ev.data.get("arguments");
        assert!(
            args != Some(&json!({})),
            "must never run list_dir with empty args"
        );
    }
}

#[tokio::test]
async fn l4_step_cap_refuses_ninth_tool_call() {
    let env = LoopEnv::new("l4");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let mut turns = Vec::new();
    for i in 1usize..=9 {
        turns.push(LoopTurn::Tools(vec![tool_call(
            &format!("tc{i}"),
            "list_dir",
            json!({"path": "downloads:/", "limit": i}),
        )]));
    }
    let llm = Arc::new(LoopScriptedLlm::new(turns));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Downloads folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert!(
        llm.call_count() >= 8,
        "loop must keep stepping to the cap"
    );
    let done_ok = step_results(&events)
        .iter()
        .filter(|d| d.get("status").and_then(|v| v.as_str()) == Some("done"))
        .count();
    assert!(
        done_ok <= 8,
        "at most 8 tool steps may execute, events={events:?}"
    );
    assert!(
        terminal_text(&events).to_ascii_lowercase().contains("step limit"),
        "cap must be visible in summary/error, events={events:?}"
    );
}

#[tokio::test]
async fn l5_repeat_guard_stops_identical_tool_call() {
    let env = LoopEnv::new("l5");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let dup = || {
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "downloads:/"}),
        )])
    };
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        dup(),
        dup(),
        LoopTurn::Prose("Unreached.".to_owned()),
    ]));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Downloads folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(
        step_results(&events).len(),
        1,
        "second identical call must not execute, events={events:?}"
    );
    let text = terminal_text(&events).to_ascii_lowercase();
    assert!(
        text.contains("repeat") || text.contains("duplicate") || text.contains("identical") || text.contains("already"),
        "guard message must surface, events={events:?}"
    );
}

#[tokio::test]
async fn l6_approval_inside_loop_allow() {
    let env = LoopEnv::new("l6allow");
    fs::write(env.downloads.join("report.txt"), b"quarterly figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "search_files",
            json!({"root": "downloads:/", "name_contains": "report"}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "tc2",
            "move_files",
            json!({
                "dest": "desktop:/",
                "groups": [{"folder": "", "files": ["downloads:/report.txt"]}],
            }),
        )]),
        LoopTurn::Prose("Report moved.".to_owned()),
    ]));
    let approvals = Arc::new(ApprovalHub::new());
    let audit = Arc::new(MemAuditSink::default());
    let rt = make_loop_runtime(&env, llm.clone(), approvals, audit.clone());
    let rid = rt
        .start_run(loop_req(
            "Find the quarterly report in Downloads and move it to the Desktop folder",
        ))
        .expect("start_run");
    let events = collect_with_approvals(&rt, &rid, true).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert!(
        events.iter().any(|e| e.event == "approval_required"),
        "move must pause for approval"
    );
    assert!(
        env.desktop.join("report.txt").is_file(),
        "approved move must execute"
    );
    assert!(
        audit.has_kind("ring_journal_applied"),
        "applied journal must be audited"
    );
    assert!(llm.call_count() >= 3, "search, move, then prose");
}

#[tokio::test]
async fn l6_approval_inside_loop_deny() {
    let env = LoopEnv::new("l6deny");
    fs::write(env.downloads.join("report.txt"), b"quarterly figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "search_files",
            json!({"root": "downloads:/", "name_contains": "report"}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "tc2",
            "move_files",
            json!({
                "dest": "desktop:/",
                "groups": [{"folder": "", "files": ["downloads:/report.txt"]}],
            }),
        )]),
        LoopTurn::Prose("Unreached.".to_owned()),
    ]));
    let approvals = Arc::new(ApprovalHub::new());
    let audit = Arc::new(MemAuditSink::default());
    let rt = make_loop_runtime(&env, llm.clone(), approvals, audit);
    let rid = rt
        .start_run(loop_req(
            "Find the quarterly report in Downloads and move it to the Desktop folder",
        ))
        .expect("start_run");
    let events = collect_with_approvals(&rt, &rid, false).await;
    assert_eq!(done_status(&events), "partial", "events={events:?}");
    assert!(
        !env.desktop.join("report.txt").exists(),
        "denied move must not execute"
    );
    assert!(
        step_results(&events)
            .iter()
            .any(|d| d.get("error").is_some_and(|e| !e.is_null())),
        "denial must surface in a step_result, events={events:?}"
    );
}

#[tokio::test]
async fn l10_no_prose_reverify_when_all_calls_succeed() {
    let env = LoopEnv::new("l10");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "downloads:/"}),
        )]),
        LoopTurn::Prose("Downloads contains a.txt.".to_owned()),
    ]));
    let rt = make_loop_runtime(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req("List the files in the Downloads folder"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    // One tool turn + one prose turn; a verified-prose pass or second
    // attempt would add calls.
    assert_eq!(llm.call_count(), 2, "no re-verify pass allowed");
    assert!(
        llm.calls().iter().all(|c| !c.has_json_schema),
        "no constrained-JSON planning calls"
    );
}
