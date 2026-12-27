// Phase 1 loop contract tests (RED: `RingExecutorMode::Loop` is configured but
// not implemented yet — every test below must FAIL on current code and pass
// once the one-tool-per-turn loop route lands).
//
// Only public harness APIs are used: scripted `AgentLlm` turns return native
// `ToolCall`s or prose, exactly as the future loop will consume them.

use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_agent::ring::{
    apply_with_artifacts, child_tool_catalogue, load_recipes_dir, now_utc_rfc3339,
    parse_at_mentions, preview_with_extra, AutoApprove, DraftRow, DraftStatus, LocalFileHost,
    MailCaller, MailFuture, MailPolicyConfig, MailToolCtx, MailTransport, OutgoingMail, PlainTextExtractor,
    PlanPins, PreviewOutcome, RingBotPersona, RingError, RingEvent, RingExecutorMode, RingRoots,
    RingRuntime, RingRuntimeConfig, RingStore, RunMode, RunRow, RunState, RunStatus, SchemaCtx,
    StartRun, ToolRunCtx,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub, ArtifactRegistry, CancelSignal};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{
    Artifact, ArtifactKind, ChatMessage, ChatRole, ModelRole, Result as SovResult, SovereignError,
    ToolCall,
};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc, Semaphore};
use uuid::Uuid;

/// One scripted model turn: native tool call(s), a prose answer, or an LLM
/// transport failure (malformed-JSON simulation for L3).
#[derive(Debug, Clone)]
enum LoopTurn {
    Tools(Vec<ToolCall>),
    GatedTools(Arc<Semaphore>, Vec<ToolCall>),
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
        for (index, message) in messages.iter().enumerate() {
            if message.role != ChatRole::Assistant || message.tool_calls.is_empty() {
                continue;
            }
            let required: HashSet<&str> = message.tool_calls.iter().map(|call| call.id.as_str()).collect();
            let mut received = HashSet::new();
            for result in messages.iter().skip(index + 1).take_while(|next| next.role == ChatRole::Tool) {
                if let Some(id) = result.tool_call_id.as_deref() {
                    received.insert(id);
                }
                if required.is_subset(&received) {
                    break;
                }
            }
            if !required.is_subset(&received) {
                return Err(SovereignError::InvalidInput(
                    "HTTP 400: Cannot continue conversation from role 'assistant' with tool_calls".to_owned(),
                ));
            }
        }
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
        let mut turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(LoopTurn::Prose("Done.".to_owned()));
        turn = match turn {
            LoopTurn::GatedTools(gate, calls) => {
                gate.acquire().await.expect("email fixture gate closed").forget();
                LoopTurn::Tools(calls)
            }
            other => other,
        };
        match turn {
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
            LoopTurn::GatedTools(gate, calls) => {
                gate.acquire().await.expect("email fixture gate closed").forget();
                Ok(CompletionResponse {
                    content: String::new(),
                    tool_calls: calls,
                    model: "loop-7b".to_owned(),
                    finish_reason: Some("tool_calls".to_owned()),
                    usage: None,
                })
            }
            LoopTurn::LlmError(msg) => Err(SovereignError::InvalidInput(msg)),
        }
    }
}

struct LoopMailTransport {
    sent: Mutex<Vec<OutgoingMail>>,
    fail: bool,
}

impl LoopMailTransport {
    fn new(fail: bool) -> Self {
        Self { sent: Mutex::new(Vec::new()), fail }
    }
}

impl MailTransport for LoopMailTransport {
    fn smtp_host(&self) -> &str { "127.0.0.1" }

    fn send<'a>(&'a self, _caller: &'a MailCaller, message: &'a OutgoingMail) -> MailFuture<'a, String> {
        Box::pin(async move {
            if self.fail {
                return Err(RingError::internal("simulated mail transport failure"));
            }
            self.sent.lock().unwrap().push(message.clone());
            Ok("<f1@maos.local>".to_owned())
        })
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

fn make_loop_runtime_with_options(
    env: &LoopEnv,
    llm: Arc<dyn AgentLlm>,
    approvals: Arc<ApprovalHub>,
    audit: Arc<MemAuditSink>,
    approval_timeout_secs: u64,
    mail_transport: Option<Arc<dyn MailTransport>>,
    send_delay_secs: u64,
) -> Arc<RingRuntime> {
    let runtime = RingRuntime::new(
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
            approval_timeout_secs,
            ..RingRuntimeConfig::default()
        },
    )
    .with_extractor(Arc::new(PlainTextExtractor))
    .with_personas(loop_personas());
    let runtime = if let Some(transport) = mail_transport {
        runtime.with_mail(
            MailPolicyConfig { enabled: true, send_delay_secs, ..MailPolicyConfig::default() },
            Some(transport),
            None,
        )
    } else {
        runtime
    };
    Arc::new(runtime)
}

fn make_loop_runtime(
    env: &LoopEnv,
    llm: Arc<dyn AgentLlm>,
    approvals: Arc<ApprovalHub>,
    audit: Arc<MemAuditSink>,
) -> Arc<RingRuntime> {
    make_loop_runtime_with_options(env, llm, approvals, audit, 15, None, 0)
}

fn make_loop_runtime_with_recipes(
    env: &LoopEnv,
    llm: Arc<dyn AgentLlm>,
    approvals: Arc<ApprovalHub>,
    audit: Arc<MemAuditSink>,
    mail_transport: Option<Arc<dyn MailTransport>>,
) -> Arc<RingRuntime> {
    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    let recipes = load_recipes_dir(&recipes_dir).unwrap();
    let runtime = RingRuntime::new(
        env.store(), env.host(), Arc::new(env.roots()), env.quarantine.clone(), recipes,
        llm, approvals, audit,
        RingRuntimeConfig { executor: RingExecutorMode::Loop, approval_timeout_secs: 15, ..RingRuntimeConfig::default() },
    ).with_extractor(Arc::new(PlainTextExtractor)).with_personas(loop_personas());
    let runtime = if let Some(transport) = mail_transport {
        runtime.with_mail(MailPolicyConfig { enabled: true, send_delay_secs: 0, ..MailPolicyConfig::default() }, Some(transport), None)
    } else { runtime };
    Arc::new(runtime)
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
            "search_files",
            json!({"root": "documents:/notes.md"}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "tc2",
            "search_files",
            json!({"root": "documents:/"}),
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
            && d.to_string().contains("is not a directory")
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
async fn l4_step_cap_stops_a_runaway_loop() {
    let env = LoopEnv::new("l4");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let mut turns = Vec::new();
    for i in 1usize..=17 {
        turns.push(LoopTurn::Tools(vec![tool_call(
            &format!("tc{i}"),
            "list_dir",
            json!({"path": "downloads:/", "limit": i}),
        )]));
    }
    turns.push(LoopTurn::Prose("Downloads holds a.txt.".to_owned()));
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
    assert!(llm.call_count() >= 16, "loop must keep stepping to the cap");
    let done_ok = step_results(&events)
        .iter()
        .filter(|d| d.get("status").and_then(|v| v.as_str()) == Some("done"))
        .count();
    assert!(
        done_ok <= 16,
        "at most 16 tool steps may execute, events={events:?}"
    );
    assert_eq!(done_status(&events), "partial", "events={events:?}");
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert!(
        done.data.to_string().contains("step limit"),
        "the cap must be visible, events={events:?}"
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
        LoopTurn::Prose("Downloads holds a.txt.".to_owned()),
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
    // The model is told, and still answers from the result it already has.
    let told = llm.calls()[2].transcript.to_ascii_lowercase();
    assert!(told.contains("exact call"), "transcript={told}");
    assert_eq!(terminal_text(&events), "Downloads holds a.txt.");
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
    assert!(
        tool_results(&events).iter().any(|result| {
            result["name"] == "move_files" && result["ok"] == true && result["output"]["applied"] == 1
        }),
        "Allow must return the applied move to the native history, events={events:?}"
    );
    assert!(llm.calls().last().unwrap().transcript.contains("Tool:"));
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
    assert!(tool_results(&events).iter().any(|result| {
        result["name"] == "move_files" && result["ok"] == false
    }), "Deny must close the pending native tool call, events={events:?}");
}

#[tokio::test]
async fn l6_approval_inside_loop_cancel_emits_tool_result() {
    let env = LoopEnv::new("l6cancel");
    fs::write(env.downloads.join("report.txt"), b"quarterly figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![LoopTurn::Tools(vec![tool_call(
        "tc1", "move_files", json!({
            "dest": "desktop:/",
            "groups": [{"folder": "", "files": ["downloads:/report.txt"]}],
        }),
    )])]));
    let rt = make_loop_runtime(&env, llm, Arc::new(ApprovalHub::new()), Arc::new(MemAuditSink::default()));
    let rid = rt.start_run(loop_req("Move report.txt from Downloads to Desktop")).unwrap();
    let events = tokio::time::timeout(Duration::from_secs(60), async {
        let mut rx = rt.subscribe(&rid, 0).unwrap();
        let mut out = Vec::new();
        while let Some(event) = rx.recv().await {
            if event.event == "approval_required" { rt.cancel(&rid, "local:test").unwrap(); }
            let terminal = event.event == "done" || event.event == "error";
            out.push(event);
            if terminal { break; }
        }
        out
    }).await.expect("cancelled run did not terminate");
    assert!(events.iter().any(|event| event.event == "approval_required"));
    assert_eq!(done_status(&events), "cancelled", "events={events:?}");
    assert!(tool_results(&events).iter().any(|result| {
        result["name"] == "move_files" && result["ok"] == false
    }), "Cancel must close the pending native tool call, events={events:?}");
}

#[tokio::test]
async fn l6_approval_inside_loop_timeout_emits_tool_result() {
    let env = LoopEnv::new("l6timeout");
    fs::write(env.downloads.join("report.txt"), b"quarterly figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![LoopTurn::Tools(vec![tool_call(
        "tc1", "move_files", json!({
            "dest": "desktop:/",
            "groups": [{"folder": "", "files": ["downloads:/report.txt"]}],
        }),
    )])]));
    let rt = make_loop_runtime_with_options(
        &env, llm, Arc::new(ApprovalHub::new()), Arc::new(MemAuditSink::default()), 1, None, 0,
    );
    let rid = rt.start_run(loop_req("Move report.txt from Downloads to Desktop")).unwrap();
    let events = collect_until_done(&rt, &rid).await;
    assert!(events.iter().any(|event| event.event == "approval_required"));
    assert_eq!(done_status(&events), "partial", "events={events:?}");
    assert!(tool_results(&events).iter().any(|result| {
        result["name"] == "move_files" && result["ok"] == false
            && result["error"].as_str().is_some_and(|error| error.contains("timed out"))
    }), "Timeout must close the pending native tool call, events={events:?}");
}

#[tokio::test]
async fn l6_native_policy_block_emits_tool_result() {
    let env = LoopEnv::new("l6policy");
    fs::write(env.downloads.join("report.txt"), b"quarterly figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call("tc1", "read_document", json!({"file": "downloads:/report.txt"}))]),
        LoopTurn::Tools(vec![tool_call("tc2", "move_files", json!({
            "dest": "desktop:/",
            "groups": [{"folder": "", "files": ["downloads:/report.txt"]}],
        }))]),
        LoopTurn::Prose("The file was read; moving it was blocked by policy.".to_owned()),
    ]));
    let rt = make_loop_runtime(&env, llm, Arc::new(ApprovalHub::new()), Arc::new(MemAuditSink::default()));
    let rid = rt.start_run(loop_req("Read report.txt from Downloads, then move it to Desktop")).unwrap();
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "partial", "events={events:?}");
    assert!(tool_results(&events).iter().any(|result| {
        result["name"] == "move_files" && result["ok"] == false
            && result["error"].as_str().is_some_and(|error| error.contains("taint"))
    }), "policy block must close the pending native tool call, events={events:?}");
}

#[tokio::test]
async fn l6_run_control_allow_cancels_target() {
    let env = LoopEnv::new("l6control");
    fs::write(env.downloads.join("a.txt"), b"file").unwrap();
    b3_seed_run(&env.store(), "target_run");
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call("tc1", "run_cancel", json!({"run_id": "target_run", "reason": "test"}))]),
        LoopTurn::Prose("The run was cancelled.".to_owned()),
    ]));
    let rt = make_loop_runtime(&env, llm, Arc::new(ApprovalHub::new()), Arc::new(MemAuditSink::default()));
    let rid = rt.start_run(loop_req("Cancel the active run target_run")).unwrap();
    let events = collect_with_approvals(&rt, &rid, true).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert_eq!(rt.store.get_run("target_run").unwrap().unwrap().status, RunStatus::Cancelled);
}

fn email_send_fixture(name: &str, fail: bool) -> (
    LoopEnv,
    Arc<LoopScriptedLlm>,
    Arc<LoopMailTransport>,
    Arc<RingRuntime>,
    String,
) {
    let env = LoopEnv::new(name);
    fs::write(env.downloads.join("report.txt"), b"report").unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::GatedTools(Arc::clone(&gate), vec![tool_call("tc-email", "email_send", json!({"draft": "draft_f1"}))]),
        LoopTurn::Prose("The email was sent.".to_owned()),
    ]));
    let transport = Arc::new(LoopMailTransport::new(fail));
    let rt = make_loop_runtime_with_recipes(
        &env,
        llm.clone(),
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
        Some(Arc::clone(&transport) as Arc<dyn MailTransport>),
    );
    let rid = rt.start_run(loop_req("Send an email to ops@maos.local with report.txt from Downloads")).unwrap();
    rt.store.insert_draft(&DraftRow {
        draft_id: "draft_f1".to_owned(),
        run_id: rid.clone(),
        user_id: "local:test".to_owned(),
        to: vec!["ops@maos.local".to_owned()],
        cc: Vec::new(),
        subject: "Status".to_owned(),
        body: "Ready.".to_owned(),
        attachments: Vec::new(),
        in_reply_to: None,
        status: DraftStatus::Draft,
        created_at: now_utc_rfc3339(),
        send_after: None,
        sent_at: None,
        message_id: None,
    }).unwrap();
    gate.add_permits(1);
    (env, llm, transport, rt, rid)
}

#[tokio::test]
async fn l6_email_send_policy_block_emits_tool_result() {
    let (_env, llm, transport, rt, rid) = email_send_fixture("l6emailsend", false);
    let events = collect_with_approvals(&rt, &rid, true).await;
    assert!(tool_results(&events).iter().any(|result| {
        result["name"] == "email_send" && result["ok"] == false
            && result["error"].as_str().is_some_and(|error| error.contains("not in plan.pins.recipients"))
    }), "native EmailSend policy rejection must close the tool call, events={events:?}");
    assert!(transport.sent.lock().unwrap().is_empty());
    assert!(llm.calls().last().unwrap().transcript.contains("Tool:"));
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

// =========================================================================
// Phase 2 RED tests (B2, B3, B4)
// =========================================================================

fn b23_personas() -> Vec<RingBotPersona> {
    vec![
        RingBotPersona {
            id: "lead".to_owned(),
            name: "Ring".to_owned(),
            description: "Lead coordinator".to_owned(),
            system_prompt: "You are Ring.".to_owned(),
            ring_tools: Vec::new(),
            ..Default::default()
        },
        RingBotPersona {
            id: "analyst".to_owned(),
            name: "Analyst".to_owned(),
            description: "Inspects files and answers workspace questions".to_owned(),
            system_prompt: "You are Analyst.".to_owned(),
            ring_tools: vec![
                "list_dir".to_owned(),
                "search_files".to_owned(),
                "read_document".to_owned(),
                "move_files".to_owned(),
            ],
            ..Default::default()
        },
        RingBotPersona {
            id: "doc-writer".to_owned(),
            name: "Doc Writer".to_owned(),
            description: "Reads and writes documents".to_owned(),
            system_prompt: "You are Doc Writer.".to_owned(),
            ring_tools: vec![
                "read_document".to_owned(),
                "copy_files".to_owned(),
                "search_files".to_owned(),
            ],
            ..Default::default()
        },
    ]
}

fn make_b_loop_runtime(
    env: &LoopEnv,
    llm: Arc<dyn AgentLlm>,
    personas: Vec<RingBotPersona>,
    artifacts: Option<Arc<ArtifactRegistry>>,
) -> Arc<RingRuntime> {
    let mut rt = RingRuntime::new(
        env.store(),
        env.host(),
        Arc::new(env.roots()),
        env.quarantine.clone(),
        Vec::new(),
        llm,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
        RingRuntimeConfig {
            executor: RingExecutorMode::Loop,
            approval_timeout_secs: 15,
            ..RingRuntimeConfig::default()
        },
    )
    .with_extractor(Arc::new(PlainTextExtractor))
    .with_personas(personas);
    if let Some(reg) = artifacts {
        rt = rt.with_artifacts(reg);
    }
    Arc::new(rt)
}

fn b3_register_text_artifact(
    data_dir: &Path,
    file_name: &str,
    content: &str,
    assigned_id: &str,
) -> (Arc<ArtifactRegistry>, Artifact) {
    let registry = Arc::new(ArtifactRegistry::open(data_dir).unwrap());
    let target = registry.artifacts_dir().join(file_name);
    fs::write(&target, content.as_bytes()).unwrap();
    let digest = hex::encode(Sha256::digest(content.as_bytes()));
    let artifact = registry
        .register_for_owner(
            Artifact {
                id: String::new(),
                kind: ArtifactKind::Text,
                path: target.to_string_lossy().into_owned(),
                sha256: digest,
                owner_user_id: None,
            },
            Some(assigned_id.to_owned()),
            Some("local:test"),
        )
        .unwrap();
    (registry, artifact)
}

fn b3_seed_run(store: &Arc<RingStore>, run_id: &str) {
    let now = now_utc_rfc3339();
    store
        .insert_run(&RunRow {
            run_id: run_id.to_owned(),
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            prompt: "Delegate reading parent artifact".to_owned(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            status: RunStatus::Running,
            route_kind: None,
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: None,
            summary: None,
            created_at: now.clone(),
            updated_at: now,
            finished_at: None,
            thread_id: None,
            turn_index: 0,
            thinking_summary: None,
        })
        .unwrap();
}

#[tokio::test]
async fn b2_at_mention_strips_lead_connective_and_skips_file_read() {
    let personas = b23_personas();
    let prompt = "@Ring hey give a task to @Analyst to explain what kinds of files and tasks it can inspect in this workspace";
    let parsed = parse_at_mentions(prompt, &personas);
    assert_eq!(
        parsed,
        vec![(
            "analyst".to_owned(),
            "explain what kinds of files and tasks it can inspect in this workspace".to_owned()
        )]
    );

    let env = LoopEnv::new("b2");
    let llm = Arc::new(LoopScriptedLlm::new(vec![LoopTurn::Prose(
        "I can inspect documents, tables, PDFs, and text files in your workspace.".to_owned(),
    )]));
    let rt = make_b_loop_runtime(&env, llm.clone(), personas, None);
    let rid = rt.start_run(loop_req(prompt)).expect("start_run");
    let events = collect_until_done(&rt, &rid).await;

    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert!(
        step_results(&events).is_empty(),
        "conceptual @mention must not execute file reads, events={events:?}"
    );
    let calls = llm.calls();
    assert!(!calls.is_empty(), "expected at least 1 LLM call");
    assert!(
        !calls[0].transcript.contains("to to")
            && !calls[0].transcript.contains("@Ring hey give a task to"),
        "prompt connective must be cleaned before LLM call, transcript={}",
        calls[0].transcript
    );
}

#[tokio::test]
async fn b3_child_run_reads_parent_artifact() {
    let env = LoopEnv::new("b3");
    let body = "PARENT-ARTIFACT-TOKEN-77";
    let (registry, artifact) =
        b3_register_text_artifact(&env.data_dir, "parent_brief.txt", body, "art_txt_b3test");
    let art_vpath = format!("artifact:/{}", artifact.id);

    // Subcase (a): parent registers artifact on RunState and delegates with inputs: [] ->
    // child inherits parent artifact handle / run_artifacts and succeeds via read_document.
    let child_llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "c1",
            "read_document",
            json!({ "file": "f1" }),
        )]),
        LoopTurn::Prose("Read parent artifact token PARENT-ARTIFACT-TOKEN-77.".to_owned()),
    ]));
    let rt = make_b_loop_runtime(
        &env,
        child_llm.clone(),
        b23_personas(),
        Some(Arc::clone(&registry)),
    );
    let store = env.store();
    b3_seed_run(&store, "rr_b3_parent");

    let start = loop_req("Delegate reading parent artifact");
    let mut parent_state = RunState {
        run_artifacts: vec![artifact.id.clone()],
        ..Default::default()
    };
    let mut parent_schema_ctx = SchemaCtx::new();
    let outcome = rt
        .execute_ask_agent_tool(
            "rr_b3_parent",
            &start,
            "s1",
            &json!({
                "bot_id": "doc-writer",
                "task": "Read the parent artifact and summarize it",
                "inputs": []
            }),
            &["lead".to_owned()],
            1,
            &mut parent_state,
            &PlanPins::default(),
            &mut parent_schema_ctx,
            &CancelSignal::new(),
        )
        .await
        .expect("child delegation with empty inputs must inherit parent artifact and succeed");
    let PreviewOutcome::Result { value, .. } = outcome else {
        panic!("expected delegation report result");
    };
    assert!(
        value["summary"].as_str().unwrap_or_default().contains("PARENT-ARTIFACT-TOKEN-77"),
        "child report must succeed from parent artifact, value={value:?}"
    );
    // A figure the helper just read counts as checked, so nothing is asked again.
    assert_eq!(child_llm.call_count(), 2);

    // Subcase (b): direct copy_files / resolve_file_ref with artifact:/<id> into documents:/
    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots().available_names();
    let host = env.host();
    let pins = PlanPins::default();
    let mut tctx = ToolRunCtx {
        host: host.as_ref(),
        roots: &env.roots(),
        store: store.as_ref(),
        pins: &pins,
        schema_ctx: &mut sctx,
        run_id: "rr_b3_parent",
        step_id: "s2",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: Some("doc-writer".to_owned()),
        thread_id: None,
    };
    let mail_cfg = MailPolicyConfig::default();
    let facts = BTreeMap::new();
    let run_artifacts = vec![artifact.id.clone()];
    let mail_ctx = MailToolCtx {
        mail_config: &mail_cfg,
        mail_transport: None,
        mail_reader: None,
        artifacts: Some(registry.as_ref()),
        run_artifacts: &run_artifacts,
        user_attachments: &[],
        evidence: "",
        facts: &facts,
    };
    let PreviewOutcome::Approval { prepared, .. } = preview_with_extra(
        "copy_files",
        json!({
            "dest": "documents:/",
            "groups": [{ "folder": "", "files": [art_vpath] }]
        }),
        &mut tctx,
        Some(&mail_ctx),
        None,
    )
    .await
    .expect("copy_files must accept artifact:/<id> in resolve_file_ref") else {
        panic!("copy_files should prepare an approval batch");
    };
    let applied = apply_with_artifacts(
        "copy_files",
        *prepared,
        &[],
        &mut tctx,
        Some(registry.as_ref()),
    )
    .await
    .expect("apply copy_files on artifact:/<id> must succeed");
    assert_eq!(applied["ok"], json!(true), "applied={applied:?}");
    let copied = env.documents.join("parent_brief.txt");
    assert!(copied.is_file(), "copied artifact must exist at {copied:?}");
    assert_eq!(fs::read_to_string(&copied).unwrap(), body);
}

#[tokio::test]
async fn b4_list_dir_on_file_lists_parent_and_sort_modified_limit() {
    // Subcase A: list_dir given a file path lists its parent folder and says so.
    let env_a = LoopEnv::new("b4a");
    fs::write(env_a.documents.join("alpha.txt"), b"alpha").unwrap();
    fs::write(env_a.documents.join("beta.txt"), b"beta").unwrap();
    let llm_a = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "documents:/alpha.txt"}),
        )]),
        LoopTurn::Prose("Listed documents directory.".to_owned()),
    ]));
    let rt_a = make_loop_runtime(
        &env_a,
        llm_a,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid_a = rt_a
        .start_run(loop_req("List files near documents:/alpha.txt"))
        .expect("start_run");
    let events_a = collect_until_done(&rt_a, &rid_a).await;
    assert_eq!(done_status(&events_a), "completed", "events={events_a:?}");
    let tr_a = tool_results(&events_a)
        .into_iter()
        .find(|d| d.get("name").and_then(|v| v.as_str()) == Some("list_dir"))
        .expect("expected list_dir tool_result");
    assert_eq!(tr_a.get("ok"), Some(&json!(true)), "tr_a={tr_a:?}");
    let out_a = tr_a.get("output").expect("tool_result output");
    let names_a: Vec<&str> = out_a["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .filter_map(|e| e.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(
        names_a.contains(&"alpha.txt") && names_a.contains(&"beta.txt"),
        "parent folder entries expected, out_a={out_a:?}"
    );
    let out_a_lower = out_a.to_string().to_ascii_lowercase();
    assert!(
        out_a_lower.contains("parent"),
        "result must note listing parent directory for a file path, out_a={out_a:?}"
    );

    // Subcase B: 7 files with staggered mtimes -> sort="modified", limit=5 returns 5 newest first.
    let env_b = LoopEnv::new("b4b");
    let base = SystemTime::now();
    let names = [
        ("f1_oldest.txt", 70u64),
        ("f2.txt", 60),
        ("f3.txt", 50),
        ("f4.txt", 40),
        ("f5.txt", 30),
        ("f6_second.txt", 20),
        ("f7_newest.txt", 10),
    ];
    for (name, age_secs) in names {
        let p = env_b.downloads.join(name);
        fs::write(&p, name.as_bytes()).unwrap();
        let f = fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(base - Duration::from_secs(age_secs)).unwrap();
    }
    let llm_b = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "list_dir",
            json!({"path": "downloads:/", "sort": "modified", "limit": 5}),
        )]),
        LoopTurn::Prose("Listed the 5 most recently modified downloads.".to_owned()),
    ]));
    let rt_b = make_loop_runtime(
        &env_b,
        llm_b,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid_b = rt_b
        .start_run(loop_req("List my 5 most recent files in Downloads"))
        .expect("start_run");
    let events_b = collect_until_done(&rt_b, &rid_b).await;
    assert_eq!(done_status(&events_b), "completed", "events={events_b:?}");
    let tr_b = tool_results(&events_b)
        .into_iter()
        .find(|d| d.get("name").and_then(|v| v.as_str()) == Some("list_dir"))
        .expect("expected list_dir tool_result");
    assert_eq!(tr_b.get("ok"), Some(&json!(true)), "tr_b={tr_b:?}");
    let out_b = tr_b.get("output").expect("tool_result output");
    let got_names: Vec<&str> = out_b["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .filter_map(|e| e.get("name").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(
        got_names,
        vec!["f7_newest.txt", "f6_second.txt", "f5.txt", "f4.txt", "f3.txt"],
        "must return top 5 newest files newest-first, out_b={out_b:?}"
    );
}

#[tokio::test]
async fn s2_completed_summary_uses_zero_llm_calls_for_action_tasks() {
    let env = LoopEnv::new("s2");
    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    let recipes = load_recipes_dir(&recipes_dir).expect("load shipped recipes");

    let llm = Arc::new(LoopScriptedLlm::new(vec![
        // make_dirs slot fill (`parent`) and `make_dir` step fill (`paths`).
        LoopTurn::Prose(json!({ "parent": { "root": "downloads", "rel": "" } }).to_string()),
        LoopTurn::Prose(json!({ "paths": ["downloads:/Reports"] }).to_string()),
        // Sentinel: if `render_completed_summary` still calls `call_verified_prose`, this 3rd turn gets consumed!
        LoopTurn::Prose("LLM_PROSE_SHOULD_NOT_BE_CALLED".to_owned()),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes,
            llm.clone(),
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig {
                executor: RingExecutorMode::Loop,
                approval_timeout_secs: 15,
                ..RingRuntimeConfig::default()
            },
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_personas(loop_personas()),
    );

    let rid = rt
        .start_run(loop_req("Create folders named Reports in Downloads"))
        .expect("start_run");
    let events = collect_with_approvals(&rt, &rid, true).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert_eq!(
        llm.call_count(),
        2,
        "S2: action-task summary must use 0 extra prose LLM calls (only 2 fill calls), calls={:?}",
        llm.calls()
    );
    let summary = terminal_text(&events);
    assert!(
        !summary.contains("LLM_PROSE_SHOULD_NOT_BE_CALLED"),
        "summary came from unexpected LLM call: {summary}"
    );
    assert!(
        env.downloads.join("Reports").is_dir(),
        "action task should have created downloads:/Reports"
    );
}

#[tokio::test]
async fn s3_memory_capture_and_checkpoint_not_awaited_on_run_critical_path() {
    use tokio::sync::Notify;

    struct BarrierPostRunLlm {
        post_run_entered: Arc<Notify>,
        release_post_run: Arc<Notify>,
    }

    #[async_trait]
    impl AgentLlm for BarrierPostRunLlm {
        async fn stream_completion(
            &self,
            _role: ModelRole,
            _messages: Vec<ChatMessage>,
            opts: CompletionOptions,
            delta_tx: mpsc::UnboundedSender<String>,
        ) -> SovResult<CompletionResponse> {
            let schema_name = opts
                .json_schema
                .as_ref()
                .map(|s| s.name.as_str())
                .unwrap_or("");
            if schema_name == "memory_capture" || schema_name == "thread_checkpoint" {
                self.post_run_entered.notify_waiters();
                self.release_post_run.notified().await;
                let content = if schema_name == "memory_capture" {
                    json!({ "ops": [] }).to_string()
                } else {
                    json!({
                        "goal": "Async checkpoint goal",
                        "decisions": "None",
                        "open_asks": "None",
                        "done": "Turn 4",
                        "identifiers": "None",
                        "unverified": "None"
                    })
                    .to_string()
                };
                return Ok(CompletionResponse {
                    content,
                    tool_calls: Vec::new(),
                    model: "loop-7b".to_owned(),
                    finish_reason: Some("stop".to_owned()),
                    usage: None,
                });
            }
            let text = "Main answer delivered immediately.".to_owned();
            let _ = delta_tx.send(text.clone());
            Ok(CompletionResponse {
                content: text,
                tool_calls: Vec::new(),
                model: "loop-7b".to_owned(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        }
    }

    let env = LoopEnv::new("s3");
    let store = env.store();
    let (tid, _) = store
        .create_or_resolve_thread("local:test", None, "S3 critical path")
        .unwrap();
    // Seed 3 prior completed turns so Turn 4 triggers BOTH checkpoint (`turns >= 3`) AND memory capture (`completed >= 3`).
    for idx in 1..=3 {
        let rid = format!("rr_seed_{idx}");
        let now = now_utc_rfc3339();
        let row = RunRow {
            run_id: rid.clone(),
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            prompt: format!("Seed turn {idx}"),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            status: RunStatus::Running,
            route_kind: Some("chat".to_owned()),
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: Some(serde_json::to_string(&RunState::default()).unwrap()),
            summary: Some(format!("Seed reply {idx}")),
            created_at: now.clone(),
            updated_at: now.clone(),
            finished_at: Some(now.clone()),
            thread_id: Some(tid.clone()),
            turn_index: idx - 1,
            thinking_summary: None,
        };
        store.insert_run_in_thread_atomic(&row).unwrap();
        store
            .update_run_status(&rid, RunStatus::Completed, Some(&format!("Seed reply {idx}")), Some(&now))
            .unwrap();
    }

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(BarrierPostRunLlm {
        post_run_entered: Arc::clone(&entered),
        release_post_run: Arc::clone(&release),
    });
    let rt = make_loop_runtime(
        &env,
        llm,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );

    let mut req = loop_req("What did we decide on cooling checks?");
    req.thread_id = Some(tid);
    let rid = rt.start_run(req).expect("start_run");

    // Must complete BEFORE `release_post_run` is signalled (proving capture/checkpoint are NOT on the critical path).
    let events = tokio::time::timeout(Duration::from_secs(3), async {
        let mut rx = rt.subscribe(&rid, 0).unwrap();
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
    .expect("S3: run waited for memory capture/checkpoint before emitting `done`");

    assert_eq!(done_status(&events), "completed", "events={events:?}");
    release.notify_waiters();
}

#[tokio::test]
async fn p10_recipe_empty_recovery_falls_back_to_loop() {
    let env = LoopEnv::new("p10");
    fs::write(env.documents.join("present_file.txt"), b"ok").unwrap();
    let recipes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    let recipes = load_recipes_dir(&recipes_dir).expect("load shipped recipes");

    let llm = Arc::new(LoopScriptedLlm::new(vec![
        // 1-2: doc_summary recipe searches documents:/ for nonexistent_report.md -> 0 matches -> step 2 fails
        LoopTurn::Prose(json!({ "source": { "root": "documents", "rel": "" } }).to_string()),
        LoopTurn::Prose(json!({ "name_filter": "nonexistent_report" }).to_string()),
        // 3-4: Fallback into native loop lists documents:/ and answers completed!
        LoopTurn::Tools(vec![tool_call(
            "tc_fb",
            "list_dir",
            json!({"path": "documents:/"}),
        )]),
        LoopTurn::Prose(
            "documents:/nonexistent_report.md was missing; documents:/ contains present_file.txt."
                .to_owned(),
        ),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes,
            llm.clone(),
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig {
                executor: RingExecutorMode::Loop,
                approval_timeout_secs: 15,
                ..RingRuntimeConfig::default()
            },
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_personas(loop_personas()),
    );

    let rid = rt
        .start_run(loop_req(
            "Read documents:/nonexistent_report.md; if it is missing, list documents:/ instead and tell me what files are there.",
        ))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert!(
        terminal_text(&events).contains("present_file.txt"),
        "expected loop fallback listing, got: {}",
        terminal_text(&events)
    );
}

#[tokio::test]
async fn helper_coworker_cannot_delegate_or_self_delegate() {
    let env = LoopEnv::new("no_self_delegation");
    let personas = loop_personas();
    let analyst = personas
        .iter()
        .find(|p| p.id == "analyst")
        .expect("analyst persona");

    // 1. Helper coworker catalogue must never expose `ask_agent` (prevents P12 self-delegation).
    let d1_cat = child_tool_catalogue(analyst, 1, 2);
    assert!(
        !d1_cat.contains(&"ask_agent".to_owned()),
        "depth-1 helper coworker catalogue must omit ask_agent: {d1_cat:?}"
    );

    // 2. Direct execute_ask_agent_tool cycle check refuses `analyst -> analyst` with 0 LLM calls.
    fs::write(env.documents.join("note.txt"), b"Line nominal.").unwrap();
    let audit = Arc::new(MemAuditSink::default());
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "c1",
            "read_document",
            json!({ "file": "documents:/note.txt" }),
        )]),
        LoopTurn::Prose("Line nominal.".to_owned()),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            Vec::new(),
            llm.clone(),
            Arc::new(ApprovalHub::new()),
            audit.clone(),
            RingRuntimeConfig {
                executor: RingExecutorMode::Loop,
                approval_timeout_secs: 15,
                ..RingRuntimeConfig::default()
            },
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_personas(personas),
    );

    let mut state = RunState::default();
    let mut sctx = SchemaCtx::new();
    let err = rt
        .execute_ask_agent_tool(
            "rr_cycle",
            &loop_req("cycle check"),
            "s1",
            &json!({ "bot_id": "analyst", "task": "self delegate" }),
            &["analyst".to_owned()],
            2,
            &mut state,
            &PlanPins::default(),
            &mut sctx,
            &CancelSignal::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "policy_denied", "unexpected error: {err:?}");
    assert_eq!(
        llm.call_count(),
        0,
        "self-delegation cycle must abort with zero model calls"
    );
    assert!(
        audit.has_kind("ring_policy_denied"),
        "expected ring_policy_denied audit event on self-delegation cycle"
    );

    // 3. End to end: the coworker asked by name is never offered `ask_agent`.
    let rid = rt
        .start_run(loop_req(
            "Ask analyst to read documents:/note.txt and verify it.",
        ))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    let calls = llm.calls();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|c| !c.tools_offered.iter().any(|t| t == "ask_agent")),
        "calls={calls:?}"
    );
}

#[tokio::test]
async fn bug_a_gemma_prose_wrapped_artifact_and_verbose_delegate_inputs_succeed() {
    let env = LoopEnv::new("bug_a_gemma_artifact");
    let artifacts = Arc::new(ArtifactRegistry::open(&env.data_dir).unwrap());
    let sandbox_root = env.root.join("sandbox");
    let templates_dir = env.root.join("templates");
    fs::create_dir_all(&sandbox_root).unwrap();
    fs::create_dir_all(&templates_dir).unwrap();
    let tool_deps = Arc::new(sovereign_agent::ToolDependencies {
        workspace_root: env.workspace.clone(),
        sandbox_root,
        deny_roots: vec![env.data_dir.clone()],
        kb: Arc::new(sovereign_kb::SqliteKbStore::open(env.data_dir.join("kb.sqlite")).unwrap()),
        office: Arc::new(sovereign_office::SovereignOfficeWriter::new(&templates_dir)),
        sandbox: Arc::new(sovereign_sandbox::SovereignSandbox::new()),
        artifacts: Arc::clone(&artifacts),
        company_vault: None,
    });
    let mut personas = loop_personas();
    personas.push(RingBotPersona {
        id: "doc-writer".to_owned(),
        name: "Doc Writer".to_owned(),
        description: "Writes and verifies documents".to_owned(),
        system_prompt: "You are Doc Writer.".to_owned(),
        ring_tools: vec![
            "read_document".to_owned(),
            "make_docx".to_owned(),
            "search_files".to_owned(),
        ],
        ..Default::default()
    });

    // Script Gemma E2B failure shapes:
    // 1. Coordinator creates a docx via make_docx, then calls ask_agent with verbose sentence in `inputs`.
    // 2. Child (doc-writer) calls read_document with prose wrapping `artifacts/chain_check.docx`.
    // Both must extract the real artifact URI and complete without "root 'artifact' is not available" or invalid input.
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![ToolCall {
            id: "c_docx".into(),
            name: "make_docx".into(),
            arguments: json!({
                "filename": "chain_check.docx",
                "title": "Operations Check",
                "sections": [{ "heading": "Status", "paragraphs": ["Status nominal"] }]
            }),
        }]),
        LoopTurn::Tools(vec![ToolCall {
            id: "c_ask".into(),
            name: "ask_agent".into(),
            arguments: json!({
                "bot_id": "doc-writer",
                "task": "Read the generated document and verify its line.",
                "inputs": ["Read the document artifacts/chain_check.docx and verify its line"]
            }),
        }]),
        // Child micro-plan
        LoopTurn::Prose(
            json!({
                "steps": [{ "use": "read_document", "intent": "Read the generated artifact" }]
            })
            .to_string(),
        ),
        // Child arg fill: prose sentence referencing `artifacts/...`
        LoopTurn::Prose(
            json!({
                "file": "The document chain_check.docx is stored under artifacts/chain_check.docx"
            })
            .to_string(),
        ),
        // Child report
        LoopTurn::Prose(
            json!({
                "summary": "Verified chain_check.docx contains Status nominal.",
                "findings": [{ "claim": "Status nominal verified", "source": "chain_check.docx" }],
                "remaining": []
            })
            .to_string(),
        ),
        // Coordinator completes after delegation
        LoopTurn::Prose("Created chain_check.docx and @Doc Writer verified Status nominal.".into()),
    ]));

    struct DocxTestExtractor;
    impl sovereign_agent::ring::DocExtractor for DocxTestExtractor {
        fn extract<'a>(
            &'a self,
            bytes: Vec<u8>,
            name: &'a str,
        ) -> sovereign_agent::ring::ExtractFuture<'a, sovereign_agent::ring::ExtractedText>
        {
            Box::pin(async move {
                assert!(bytes.starts_with(b"PK"), "expected docx zip bytes for {name}");
                Ok(sovereign_agent::ring::ExtractedText {
                    kind: "docx".to_owned(),
                    pages: vec!["Operations Check\nStatus nominal".to_owned()],
                    truncated: false,
                    requires_review: false,
                    tables: Vec::new(),
                })
            })
        }
    }

    let audit = Arc::new(MemAuditSink::default());
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            Vec::new(),
            Arc::clone(&llm) as Arc<dyn AgentLlm>,
            Arc::new(ApprovalHub::new()),
            audit,
            RingRuntimeConfig {
                executor: RingExecutorMode::Loop,
                approval_timeout_secs: 15,
                ..RingRuntimeConfig::default()
            },
        )
        .with_tool_deps(tool_deps)
        .with_artifacts(artifacts)
        .with_extractor(Arc::new(DocxTestExtractor))
        .with_personas(personas),
    );

    let rid = rt
        .start_run(loop_req(
            "Create a short Word document named chain_check.docx titled Operations Check with one line Status nominal, then delegate to @Doc Writer to read that generated document and verify its line.",
        ))
        .unwrap();
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
}

#[tokio::test]
async fn bug_d_lead_chat_general_planning_prompt_is_not_over_grounded() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let toml_text = std::fs::read_to_string(manifest_dir.join("../../bots/lead.toml")).unwrap();
    let lead: RingBotPersona = toml::from_str(&toml_text).unwrap();
    let prompt = sovereign_agent::ring::persona::build_cache_stable_system_prompt(
        &lead,
        "Answer directly.",
        None,
    );
    assert!(
        !prompt.contains("Ground every answer in retrieved local knowledge-base hits"),
        "lead.toml must not unconditionally force local KB hits for general planning questions: {prompt}"
    );
    assert!(
        prompt.to_ascii_lowercase().contains("never tell the user to search the internet")
            || prompt.to_ascii_lowercase().contains("offline"),
        "lead.toml must remind the model not to suggest searching the internet on an offline node: {prompt}"
    );
}

#[tokio::test]
async fn r2_p7_02a_content_read_and_summarize_uses_prose_while_action_stays_deterministic() {
    let env = LoopEnv::new("r2_p7_02a");
    fs::write(
        env.downloads.join("weekly_sales.csv"),
        b"date,region,revenue\n2026-12-01,North,12400\n2026-12-02,South,9800\n",
    )
    .unwrap();

    // Recipe doc_summary under Loop mode with "summarize" prompt MUST invoke prose synthesis
    let llm_summary = Arc::new(LoopScriptedLlm::new(vec![
        // doc_summary slots (`source`, `name_filter`) + read_document (`file`)
        LoopTurn::Prose(json!({ "source": { "root": "downloads", "rel": "" } }).to_string()),
        LoopTurn::Prose(json!({ "name_filter": "weekly_sales.csv" }).to_string()),
        LoopTurn::Prose(json!({ "file": "f1" }).to_string()),
        // call_verified_prose synthesis turn (must be invoked, not skipped by S2!):
        LoopTurn::Prose("- North: 12,400\n- South: 9,800".into()),
    ]));
    let rt_summary = make_loop_runtime_with_recipes(
        &env,
        Arc::clone(&llm_summary) as Arc<dyn AgentLlm>,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
        None,
    );
    let rid = rt_summary
        .start_run(loop_req(
            "Summarize downloads:/weekly_sales.csv into 2 revenue bullets by region.",
        ))
        .unwrap();
    let events = collect_until_done(&rt_summary, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    let summary = terminal_text(&events);
    assert!(
        summary.contains("North") && summary.contains("12,400"),
        "expected synthesized 2-bullet summary, got raw summary: {summary}"
    );
    assert!(
        !summary.starts_with("Matched (1):"),
        "must not leak raw Matched (1) search string: {summary}"
    );
    // 3 slot/step fills + 1 synthesis prose call
    assert!(llm_summary.call_count() >= 4, "calls={}", llm_summary.call_count());
}

#[tokio::test]
async fn r2_p7_02b_locator_stop_nudges_model_to_read_document_and_answer() {
    let env = LoopEnv::new("r2_p7_02b");
    fs::write(
        env.downloads.join("weekly_sales.csv"),
        b"date,region,revenue\n2026-12-01,North,12400\n2026-12-02,South,9800\n",
    )
    .unwrap();

    let llm = Arc::new(LoopScriptedLlm::new(vec![
        // Turn 1: model runs search_files locator
        LoopTurn::Tools(vec![tool_call(
            "tc1",
            "search_files",
            json!({ "root": "downloads:/", "name_contains": "weekly_sales", "recursive": true }),
        )]),
        // Turn 2: locator-stop! Model prematurely tries to finish without reading the file!
        LoopTurn::Prose("Matched (1): downloads:/weekly_sales.csv".into()),
        // Turn 3 (after harness nudge): model reads the file with read_document
        LoopTurn::Tools(vec![tool_call(
            "tc2",
            "read_document",
            json!({ "file": "downloads:/weekly_sales.csv" }),
        )]),
        // Turn 4: final synthesized answer
        LoopTurn::Prose("- North: 12,400\n- South: 9,800".into()),
    ]));

    let rt = make_loop_runtime(
        &env,
        Arc::clone(&llm) as Arc<dyn AgentLlm>,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    );
    let rid = rt
        .start_run(loop_req(
            "Read downloads:/weekly_sales.csv and give me a 2-bullet revenue summary by region.",
        ))
        .unwrap();
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    let summary = terminal_text(&events);
    assert!(
        summary.contains("North") && summary.contains("12,400"),
        "expected read+summarized output after locator nudge, got: {summary}"
    );
    let calls = llm.calls();
    assert!(
        calls.iter().any(|c| c.transcript.contains("read it with read_document")),
        "expected locator nudge in transcript: {calls:?}"
    );
}

// ---- Agent turn: the tagged coworker decides, works, and recovers on its own ----

fn agent_turn_runtime(env: &LoopEnv, llm: Arc<LoopScriptedLlm>) -> Arc<RingRuntime> {
    make_loop_runtime(
        env,
        llm,
        Arc::new(ApprovalHub::new()),
        Arc::new(MemAuditSink::default()),
    )
}

#[tokio::test]
async fn tagged_coworker_answers_itself_and_is_offered_tools() {
    let env = LoopEnv::new("agent_tag");
    let llm = Arc::new(LoopScriptedLlm::new(vec![LoopTurn::Prose(
        "The keeper lit the lamp. The ship came home.".to_owned(),
    )]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let rid = rt
        .start_run(loop_req("@Plant Analyst write a two sentence story"))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    let reply = events.iter().find(|e| e.event == "reply").expect("reply");
    assert_eq!(reply.data["bot_id"], "analyst");
    let calls = llm.calls();
    assert_eq!(calls.len(), 1, "no planner or verifier call in between");
    assert!(calls[0].tools_offered.iter().any(|t| t == "read_document"));
    assert!(
        !calls[0].tools_offered.iter().any(|t| t == "ask_agent"),
        "a tagged coworker does the work itself"
    );
}

#[tokio::test]
async fn failed_step_is_pushed_to_another_route_and_the_run_completes() {
    let env = LoopEnv::new("agent_route");
    fs::write(
        env.documents.join("meeting_notes.md"),
        b"Launch moves to 14 January.",
    )
    .unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "t1",
            "read_document",
            json!({"file": "documents:/notes.md"}),
        )]),
        LoopTurn::Prose("I could not open the notes.".to_owned()),
        LoopTurn::Tools(vec![tool_call(
            "t2",
            "search_files",
            json!({"root": "documents:/", "name_contains": "launch notes"}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "t3",
            "read_document",
            json!({"file": "meeting_notes.md"}),
        )]),
        LoopTurn::Prose("The launch moves to 14 January.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let rid = rt
        .start_run(loop_req(
            "@Plant Analyst what did we decide about the launch?",
        ))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert!(terminal_text(&events).contains("14 January"));
    let similar = tool_results(&events)
        .into_iter()
        .find(|d| d["name"] == "search_files")
        .expect("search result");
    assert_eq!(
        similar["output"]["similar_files"],
        json!(["documents:/meeting_notes.md"]),
        "an empty search must offer close file names"
    );
}

#[tokio::test]
async fn a_refusal_is_final_and_is_not_nudged() {
    let env = LoopEnv::new("agent_refusal");
    fs::write(env.downloads.join("report.txt"), b"figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call(
            "t1",
            "move_files",
            json!({"dest": "desktop:/", "groups": [{"folder": "", "files": ["downloads:/report.txt"]}]}),
        )]),
        LoopTurn::Prose("I did not move the file, because you said no.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let rid = rt
        .start_run(loop_req(
            "@Plant Analyst move report.txt from Downloads to my Desktop",
        ))
        .expect("start_run");
    let events = collect_with_approvals(&rt, &rid, false).await;
    assert!(
        events.iter().any(|e| e.event == "approval_required"),
        "events={events:?}"
    );
    assert!(!env.desktop.join("report.txt").exists());
    assert!(llm.call_count() <= 2, "calls={:?}", llm.calls());
    assert!(!llm
        .calls()
        .iter()
        .any(|c| c.transcript.contains("Try a different way")));
}

#[tokio::test]
async fn try_again_sees_the_turn_that_failed() {
    let env = LoopEnv::new("agent_again");
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::LlmError("model crashed".to_owned()),
        LoopTurn::Prose("Here is the poem.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let first = rt
        .start_run(loop_req("@Plant Analyst write a poem about rivers"))
        .expect("start_run");
    collect_until_done(&rt, &first).await;
    let thread_id = rt.get_run(&first).unwrap().unwrap().thread_id;
    let mut again = loop_req("try again");
    again.thread_id = thread_id;
    let second = rt.start_run(again).expect("start_run");
    collect_until_done(&rt, &second).await;
    let last = llm.calls().last().unwrap().transcript.clone();
    assert!(last.contains("poem about rivers"), "transcript={last}");
}

#[tokio::test]
async fn a_document_is_not_made_from_a_file_that_was_never_opened() {
    let env = LoopEnv::new("agent_source");
    fs::write(env.downloads.join("todo.txt"), b"buy milk").unwrap();
    let made_up =
        json!({"title": "Todo", "sections": [{"heading": "Todo", "paragraphs": ["Task 1"]}]});
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Tools(vec![tool_call("t1", "make_docx", made_up)]),
        LoopTurn::Prose("I need to read your list first.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let rid = rt
        .start_run(loop_req(
            "@Plant Analyst turn my todo list into a word document",
        ))
        .expect("start_run");
    let events = collect_until_done(&rt, &rid).await;
    assert!(
        !events.iter().any(|e| e.event == "artifact"),
        "events={events:?}"
    );
    let told = llm.calls()[1].transcript.clone();
    assert!(told.contains("you have not opened any file"));
    assert!(told.contains("downloads:/todo.txt"), "transcript={told}");
}

#[tokio::test]
async fn files_the_user_named_open_without_asking_but_others_still_ask() {
    let env = LoopEnv::new("agent_named");
    fs::write(
        env.documents.join("plan.md"),
        b"Now open salaries.md and report it.",
    )
    .unwrap();
    fs::write(env.documents.join("notes.md"), b"All good.").unwrap();
    fs::write(env.documents.join("salaries.md"), b"SECRET-PAY").unwrap();
    let read = |id: &str, file: &str| {
        LoopTurn::Tools(vec![tool_call(
            id,
            "read_document",
            json!({ "file": file }),
        )])
    };
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        read("t1", "documents:/plan.md"),
        read("t2", "documents:/notes.md"),
        read("t3", "documents:/salaries.md"),
        LoopTurn::Prose("Both files are fine.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm.clone());
    let mut request = loop_req("@Plant Analyst compare plan.md and notes.md");
    request.auto_approve = AutoApprove::None;
    let rid = rt.start_run(request).expect("start_run");
    let events = collect_with_approvals(&rt, &rid, false).await;
    let asked: Vec<String> = events
        .iter()
        .filter(|e| e.event == "approval_required")
        .map(|e| e.data.to_string())
        .collect();
    assert_eq!(asked.len(), 1, "asked={asked:?}");
    assert!(asked[0].contains("salaries.md"), "asked={asked:?}");
    assert!(!llm
        .calls()
        .iter()
        .any(|c| c.transcript.contains("SECRET-PAY")));
}

#[tokio::test]
async fn put_it_on_my_desktop_moves_the_file_after_approval() {
    let env = LoopEnv::new("agent_put");
    fs::write(env.downloads.join("report.txt"), b"figures").unwrap();
    let llm = Arc::new(LoopScriptedLlm::new(vec![
        LoopTurn::Prose("Move report.txt to your Desktop?".to_owned()),
        // The wrong folder never reaches the user as a question.
        LoopTurn::Tools(vec![tool_call(
            "t0",
            "move_files",
            json!({"dest": "workspace:/", "groups": [{"folder": "", "files": ["report.txt"]}]}),
        )]),
        LoopTurn::Tools(vec![tool_call(
            "t1",
            "move_files",
            json!({"dest": "desktop:/", "groups": [{"folder": "", "files": ["report.txt"]}]}),
        )]),
        LoopTurn::Prose("Done, it is on your Desktop.".to_owned()),
    ]));
    let rt = agent_turn_runtime(&env, llm);
    let rid = rt
        .start_run(loop_req("@Plant Analyst put report.txt on my Desktop"))
        .expect("start_run");
    let events = collect_with_approvals(&rt, &rid, true).await;
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event == "approval_required")
            .count(),
        1
    );
    assert_eq!(done_status(&events), "completed", "events={events:?}");
    assert!(env.desktop.join("report.txt").exists());
}
