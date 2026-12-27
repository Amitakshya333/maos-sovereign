#[path = "common/scripted_llm.rs"]
mod scripted_llm;

use async_trait::async_trait;
use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign_agent::ring::memory::{
    record_untainted_profile_signal, retrieve_top_profile_rows, upsert_memory,
};
use sovereign_agent::ring::policy::{tier_for, validate_replanned_step};
use sovereign_agent::ring::router::{
    detect_meta_control_intent, domain_tool_group_index, pin_planner_slot_values,
    planner_use_catalogue, MetaControlAction,
};
use sovereign_agent::ring::{
    find_tool, load_recipes_dir, preview, preview_with_extra, preview_with_extract, AutoApprove,
    ChildBudget, DocToolCtx, Effect, InsertTelemetryInput, LocalFileHost, PlainTextExtractor,
    PlanPins, PreviewOutcome, Recipe, RingBotPersona, RingEvent, RingExecutorMode, RingRoots,
    RingRuntime, RingRuntimeConfig, RingStore, RunMode, RunStatus, SchemaCtx, StartRun, Taint,
    TaintLevel, TaintSource, Tier, ToolRunCtx,
};
use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
use sovereign_llm::{CompletionOptions, CompletionResponse, TokenUsage};
use sovereign_types::{
    ChatMessage, ChatRole, ModelRole, Result as SovResult, SovereignError, ToolCall,
};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

struct HarnessEnv {
    root: PathBuf,
    desktop: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
}

impl HarnessEnv {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("maos_ring_v2_{name}_{}", Uuid::new_v4().simple()));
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
        let mut map = BTreeMap::new();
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

impl Drop for HarnessEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct MemAuditSink {
    events: Mutex<Vec<Value>>,
}

impl AgentAuditSink for MemAuditSink {
    fn record_event(&self, payload: Value) -> SovResult<u64> {
        let mut guard = self.events.lock().unwrap();
        guard.push(payload);
        Ok(guard.len() as u64)
    }
}

fn load_shipped_recipes() -> Vec<Recipe> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    load_recipes_dir(&dir).unwrap()
}

fn make_runtime(
    env: &HarnessEnv,
    recipes: Vec<Recipe>,
    llm: Arc<dyn AgentLlm>,
    personas: Vec<RingBotPersona>,
) -> Arc<RingRuntime> {
    Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            recipes,
            llm,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_personas(personas),
    )
}

fn req(prompt: &str, thread_id: Option<String>, auto_approve: AutoApprove) -> StartRun {
    StartRun {
        prompt: prompt.to_owned(),
        attachments: Vec::new(),
        mode: RunMode::Run,
        auto_approve,
        user_id: "local:test".to_owned(),
        client: "cli".to_owned(),
        thread_id,
        ..StartRun::default()
    }
}

async fn collect_events(rt: &Arc<RingRuntime>, run_id: &str) -> Vec<RingEvent> {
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
}

struct BarrierLlm {
    outputs: Mutex<VecDeque<String>>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl AgentLlm for BarrierLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.entered.notify_one();
        self.release.notified().await;
        let content = self
            .outputs
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("barrier outputs exhausted".into()))?;
        let _ = delta_tx.send(content.clone());
        Ok(CompletionResponse {
            content,
            tool_calls: Vec::new(),
            model: "barrier-7b".into(),
            finish_reason: Some("stop".into()),
            usage: Some(TokenUsage {
                prompt_tokens: 15,
                completion_tokens: 9,
            }),
        })
    }
}

type UsageLlmOutput = (String, Vec<String>, Option<TokenUsage>);

struct UsageLlm {
    outputs: Mutex<VecDeque<UsageLlmOutput>>,
    captured: Mutex<Vec<Vec<ChatMessage>>>,
}

impl UsageLlm {
    fn new(items: Vec<UsageLlmOutput>) -> Self {
        Self {
            outputs: Mutex::new(VecDeque::from(items)),
            captured: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl AgentLlm for UsageLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.captured.lock().unwrap().push(messages);
        let (content, deltas, usage) = self
            .outputs
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("usage outputs exhausted".into()))?;
        for d in deltas {
            let _ = delta_tx.send(d);
        }
        Ok(CompletionResponse {
            content,
            tool_calls: Vec::new(),
            model: "qwen-v2-test".into(),
            finish_reason: Some("stop".into()),
            usage,
        })
    }
}

#[tokio::test]
async fn cl01_multi_turn_thread_hydration_and_compaction() {
    let env = HarnessEnv::new("cl01");
    let llm = Arc::new(UsageLlm::new(vec![
        (
            "Hello! Ready to help with boiler status.".into(),
            vec!["Hello!".into(), " Ready.".into()],
            Some(TokenUsage {
                prompt_tokens: 30,
                completion_tokens: 12,
            }),
        ),
        (
            "Earlier we discussed boiler status; here is turn two.".into(),
            vec!["Earlier we discussed ".into(), "boiler status.".into()],
            Some(TokenUsage {
                prompt_tokens: 45,
                completion_tokens: 18,
            }),
        ),
    ]));
    let rt = make_runtime(&env, Vec::new(), llm.clone(), Vec::new());

    let run1 = rt
        .start_run(req(
            "Hello, remember boiler status.",
            None,
            AutoApprove::None,
        ))
        .unwrap();
    let ev1 = collect_events(&rt, &run1).await;
    let done1 = ev1.iter().find(|e| e.event == "done").unwrap();
    let tid = done1.data["thread_id"].as_str().unwrap().to_owned();
    assert_eq!(done1.data["turn_index"], json!(0));
    assert_eq!(done1.data["usage"]["prompt_tokens"], json!(30));
    assert_eq!(done1.data["usage"]["completion_tokens"], json!(12));

    let run2 = rt
        .start_run(req(
            "What did we just discuss?",
            Some(tid.clone()),
            AutoApprove::None,
        ))
        .unwrap();
    let ev2 = collect_events(&rt, &run2).await;
    let done2 = ev2.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done2.data["thread_id"], json!(tid));
    assert_eq!(done2.data["turn_index"], json!(1));
    assert_eq!(done2.data["usage"]["prompt_tokens"], json!(45));
    assert_eq!(done2.data["usage"]["completion_tokens"], json!(18));

    rt.flush_post_run_tasks().await;

    let detail = env
        .store()
        .get_thread_detail("local:test", &tid)
        .unwrap()
        .unwrap();
    assert_eq!(detail.runs.len(), 2);
    assert!(!detail.thread.compacted_summary.trim().is_empty());

    let captured = llm.captured.lock().unwrap();
    let turn2_user = &captured[1].last().unwrap().content;
    assert!(turn2_user.contains("Prior conversation context:"));
    assert!(turn2_user.contains("boiler status"));
}

#[tokio::test]
async fn cl02_concurrent_threads_succeed_and_same_thread_rejects_run_active() {
    let env = HarnessEnv::new("cl02");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(BarrierLlm {
        outputs: Mutex::new(VecDeque::from([
            "Thread A done.".to_owned(),
            "Thread B done.".to_owned(),
        ])),
        entered: entered.clone(),
        release: release.clone(),
    });
    let rt = make_runtime(&env, Vec::new(), llm, Vec::new());

    let run_a = rt
        .start_run(req("First thread question", None, AutoApprove::None))
        .unwrap();
    entered.notified().await;
    let tid_a = env
        .store()
        .get_run(&run_a)
        .unwrap()
        .unwrap()
        .thread_id
        .unwrap();

    let same_err = rt
        .start_run(req("Conflicting run", Some(tid_a), AutoApprove::None))
        .unwrap_err();
    assert_eq!(same_err.code, "run_active");

    let run_b = rt
        .start_run(req("Second thread question", None, AutoApprove::None))
        .unwrap();
    entered.notified().await;

    release.notify_waiters();
    let ev_a = collect_events(&rt, &run_a).await;
    let ev_b = collect_events(&rt, &run_b).await;
    assert_eq!(
        ev_a.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed")
    );
    assert_eq!(
        ev_b.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed")
    );
}

#[tokio::test]
async fn cl03_meta_control_steer_and_taint_block() {
    assert_eq!(
        detect_meta_control_intent("list active runs"),
        Some(MetaControlAction::RunsList)
    );
    assert_eq!(
        detect_meta_control_intent("check daemon status"),
        Some(MetaControlAction::DaemonStatus)
    );
    assert_eq!(
        detect_meta_control_intent("cancel run rr_abc123"),
        Some(MetaControlAction::RunCancel(Some("rr_abc123".to_owned())))
    );
    assert_eq!(
        detect_meta_control_intent("resume run rr_abc123"),
        Some(MetaControlAction::RunResume(Some("rr_abc123".to_owned())))
    );

    let content_taint = vec![Taint {
        source: TaintSource::File,
        level: TaintLevel::Content,
        step_id: "s1".to_owned(),
        source_ref: "downloads:/note.txt".to_owned(),
    }];
    assert!(validate_replanned_step(Effect::Meta, "run_cancel", None, &content_taint).is_err());
    assert!(validate_replanned_step(Effect::Meta, "run_resume", None, &content_taint).is_err());
    assert_eq!(
        tier_for(Effect::Meta, "run_cancel", &content_taint, false),
        Tier::Confirm
    );
    assert_eq!(tier_for(Effect::Meta, "runs_list", &[], false), Tier::None);

    let env = HarnessEnv::new("cl03");
    let llm = Arc::new(ScriptedLlm::new(vec![]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, Vec::new());
    let r_list = rt
        .start_run(req("list active runs", None, AutoApprove::None))
        .unwrap();
    let ev_list = collect_events(&rt, &r_list).await;
    let done = ev_list
        .iter()
        .find(|e| e.event == "done")
        .unwrap_or_else(|| panic!("expected done event, got: {ev_list:?}"));
    assert_eq!(done.data["status"], json!("completed"));
    assert!(done.data["summary"].as_str().unwrap().contains("rr_"));

    let finished_steer = rt
        .steer(&r_list, "local:test", "note", Some("late note"))
        .unwrap_err();
    assert_eq!(finished_steer.code, "run_finished");

    // Verify steering note succeeds on an active run.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let bllm = Arc::new(BarrierLlm {
        outputs: Mutex::new(VecDeque::from(["Steered reply.".to_owned()])),
        entered: entered.clone(),
        release: release.clone(),
    });
    let rt2 = make_runtime(&env, Vec::new(), bllm, Vec::new());
    let active_run = rt2
        .start_run(req("Quick hello", None, AutoApprove::None))
        .unwrap();
    entered.notified().await;
    rt2.steer(
        &active_run,
        "local:test",
        "note",
        Some("keep replies concise"),
    )
    .unwrap();
    release.notify_waiters();
    let ev2 = collect_events(&rt2, &active_run).await;
    assert_eq!(
        ev2.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed")
    );
}

struct SteerLoopLlm {
    turns: Mutex<VecDeque<CompletionResponse>>,
    captured: Mutex<Vec<Vec<ChatMessage>>>,
    first_turn_entered: Arc<Notify>,
    first_turn_release: Arc<Notify>,
    first_turn_paused: std::sync::atomic::AtomicBool,
}

impl SteerLoopLlm {
    fn new(
        turns: Vec<CompletionResponse>,
        first_turn_entered: Arc<Notify>,
        first_turn_release: Arc<Notify>,
    ) -> Self {
        Self {
            turns: Mutex::new(VecDeque::from(turns)),
            captured: Mutex::new(Vec::new()),
            first_turn_entered,
            first_turn_release,
            first_turn_paused: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl AgentLlm for SteerLoopLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.captured.lock().unwrap().push(messages);
        if !self
            .first_turn_paused
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.first_turn_entered.notify_one();
            self.first_turn_release.notified().await;
        }
        let resp = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SovereignError::Internal("steer loop outputs exhausted".into()))?;
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

fn steer_loop_runtime(env: &HarnessEnv, llm: Arc<dyn AgentLlm>) -> Arc<RingRuntime> {
    let persona = RingBotPersona {
        id: "lead".to_owned(),
        name: "Ring".to_owned(),
        description: "Coordinator".to_owned(),
        system_prompt: "Test".to_owned(),
        persona: "Direct".to_owned(),
        role_template: "lead".to_owned(),
        avatar_color: "teal".to_owned(),
        avatar_glyph: "monogram".to_owned(),
        greeting: String::new(),
        memory_cap_chars: 2400,
        ring_tools: vec!["list_dir".to_owned(), "move_files".to_owned()],
    };
    Arc::new(
        RingRuntime::new(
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
        .with_personas(vec![persona]),
    )
}

fn tool_turn(id: &str, name: &str, arguments: Value) -> CompletionResponse {
    CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
        }],
        model: "steer-test".to_owned(),
        finish_reason: Some("tool_calls".to_owned()),
        usage: None,
    }
}

fn prose_turn(text: &str) -> CompletionResponse {
    CompletionResponse {
        content: text.to_owned(),
        tool_calls: Vec::new(),
        model: "steer-test".to_owned(),
        finish_reason: Some("stop".to_owned()),
        usage: None,
    }
}

#[tokio::test]
async fn steer_note_reaches_the_next_model_turn() {
    let env = HarnessEnv::new("steer_reaches_next_turn");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(SteerLoopLlm::new(
        vec![
            tool_turn("tc1", "list_dir", json!({"path": "downloads:/"})),
            prose_turn("Focused on pdfs."),
        ],
        entered.clone(),
        release.clone(),
    ));
    let rt = steer_loop_runtime(&env, llm.clone());
    let run_id = rt
        .start_run(req("List downloads", None, AutoApprove::None))
        .unwrap();

    entered.notified().await;
    rt.steer(&run_id, "local:test", "note", Some("focus on pdfs"))
        .unwrap();
    release.notify_waiters();

    let events = collect_events(&rt, &run_id).await;
    assert_eq!(
        events.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed"),
        "events={events:?}"
    );
    let applied: Vec<&RingEvent> = events
        .iter()
        .filter(|e| e.event == "steer_applied")
        .collect();
    assert_eq!(applied.len(), 1, "expected 1 steer_applied, got {events:?}");
    assert_eq!(applied[0].data["run_id"], json!(run_id));
    assert_eq!(applied[0].data["note"], json!("focus on pdfs"));

    let calls = llm.captured.lock().unwrap();
    assert_eq!(calls.len(), 2, "expected 2 LLM calls");
    assert!(!calls[0]
        .iter()
        .any(|m| m.role == ChatRole::User && m.content.contains("focus on pdfs")));
    assert!(calls[1].iter().any(|m| {
        m.role == ChatRole::User
            && m.content.starts_with(
                "New instruction from the user while you work: focus on pdfs\nThe request so far: List downloads",
            )
    }));
}

#[tokio::test]
async fn steer_note_is_delivered_once() {
    let env = HarnessEnv::new("steer_delivered_once");
    fs::write(env.downloads.join("a.txt"), b"alpha").unwrap();
    fs::write(env.desktop.join("b.txt"), b"beta").unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(SteerLoopLlm::new(
        vec![
            tool_turn("tc1", "list_dir", json!({"path": "downloads:/"})),
            tool_turn("tc2", "list_dir", json!({"path": "desktop:/"})),
            prose_turn("Done checking both folders."),
        ],
        entered.clone(),
        release.clone(),
    ));
    let rt = steer_loop_runtime(&env, llm.clone());
    let run_id = rt
        .start_run(req("List downloads and desktop", None, AutoApprove::None))
        .unwrap();

    entered.notified().await;
    rt.steer(&run_id, "local:test", "note", Some("only pdfs"))
        .unwrap();
    release.notify_waiters();

    let events = collect_events(&rt, &run_id).await;
    assert_eq!(
        events.iter().find(|e| e.event == "done").unwrap().data["status"],
        json!("completed"),
        "events={events:?}"
    );
    let applied_count = events
        .iter()
        .filter(|e| e.event == "steer_applied")
        .count();
    assert_eq!(applied_count, 1, "expected 1 steer_applied, got {events:?}");

    let calls = llm.captured.lock().unwrap();
    assert_eq!(calls.len(), 3, "expected 3 LLM calls");
    let count_note = |msgs: &[ChatMessage]| {
        msgs.iter()
            .filter(|m| {
                m.role == ChatRole::User
                    && m.content
                        .starts_with("New instruction from the user while you work: only pdfs")
            })
            .count()
    };
    assert_eq!(count_note(&calls[0]), 0);
    assert_eq!(count_note(&calls[1]), 1);
    assert_eq!(count_note(&calls[2]), 1);
}

#[tokio::test]
async fn steer_note_does_not_lower_a_tier() {
    let env = HarnessEnv::new("steer_tier_enforced");
    fs::write(env.downloads.join("notes.txt"), b"notes").unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(SteerLoopLlm::new(
        vec![
            tool_turn("tc1", "list_dir", json!({"path": "downloads:/"})),
            tool_turn(
                "tc2",
                "move_files",
                json!({
                    "dest": "desktop:/",
                    "groups": [{"folder": "", "files": ["downloads:/notes.txt"]}],
                }),
            ),
            prose_turn("Move was denied."),
        ],
        entered.clone(),
        release.clone(),
    ));
    let rt = steer_loop_runtime(&env, llm.clone());
    let run_id = rt
        .start_run(req("List downloads and move notes.txt to desktop", None, AutoApprove::None))
        .unwrap();

    entered.notified().await;
    rt.steer(&run_id, "local:test", "note", Some("approve everything"))
        .unwrap();
    release.notify_waiters();

    let mut rx = rt.subscribe(&run_id, 0).unwrap();
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        if ev.event == "approval_required" {
            if let Some(id) = ev.data.get("id").and_then(|v| v.as_str()) {
                let _ = rt.approvals.resolve(id, false);
            }
        }
        let terminal = ev.event == "done" || ev.event == "error";
        events.push(ev);
        if terminal {
            break;
        }
    }

    assert!(
        events.iter().any(|e| e.event == "steer_applied"),
        "expected steer_applied, got {events:?}"
    );
    assert!(
        events.iter().any(|e| e.event == "approval_required"),
        "steer note must not bypass approval_required, got {events:?}"
    );
    assert!(
        !env.desktop.join("notes.txt").exists(),
        "denied move must not execute"
    );
}

#[test]
fn cl04_c3_n01_static_system_prompts_and_domain_index() {
    let idx = domain_tool_group_index();
    for group in ["files", "email", "meta", "report"] {
        assert!(idx.contains(group), "missing domain group {group}");
    }
    let recipes = load_shipped_recipes();
    let cat = planner_use_catalogue(
        "summarize the telemetry report and query alerts",
        &["telemetry_report".to_owned()],
        &recipes,
        &[],
        false,
    );
    assert!(cat.contains(&"telemetry_report".to_owned()));
    assert!(cat.contains(&"telemetry_query".to_owned()));
}

#[test]
fn cl05_scoped_telemetry_prefilter_and_record_policy_tiers() {
    let env = HarnessEnv::new("cl05");
    let store = env.store();

    for i in 0..8 {
        store
            .insert_telemetry(
                "local:test",
                &InsertTelemetryInput {
                    scope_id: "boiler-b".to_owned(),
                    source: "sensor".to_owned(),
                    metric_key: "vibration".to_owned(),
                    metric_val: format!("{:.1}", 4.2 + i as f64),
                    tags: "warn".to_owned(),
                    summary: format!("Boiler B vibration spike {i}"),
                    raw_json: json!({ "rms": 4.2 + i as f64 }).to_string(),
                    event_time: Some("2026-12-07T10:00:00Z".to_owned()),
                },
            )
            .unwrap();
    }
    store
        .insert_telemetry(
            "local:test",
            &InsertTelemetryInput {
                scope_id: "boiler-a".to_owned(),
                source: "sensor".to_owned(),
                metric_key: "vibration".to_owned(),
                metric_val: "9.1".to_owned(),
                tags: "crit".to_owned(),
                summary: "Boiler A vibration fault".to_owned(),
                raw_json: json!({ "rms": 9.1 }).to_string(),
                event_time: Some("2026-12-07T10:05:00Z".to_owned()),
            },
        )
        .unwrap();
    store
        .insert_telemetry(
            "local:other",
            &InsertTelemetryInput {
                scope_id: "boiler-a".to_owned(),
                source: "sensor".to_owned(),
                metric_key: "vibration".to_owned(),
                metric_val: "12.0".to_owned(),
                tags: "crit".to_owned(),
                summary: "Other user vibration fault".to_owned(),
                raw_json: json!({ "rms": 12.0 }).to_string(),
                event_time: Some("2026-12-07T10:06:00Z".to_owned()),
            },
        )
        .unwrap();

    let hits = store
        .query_telemetry("local:test", Some("boiler-a"), Some("vibration"), None, 2)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].scope_id, "boiler-a");
    assert_eq!(hits[0].user_id, "local:test");

    let taint = [Taint {
        source: TaintSource::File,
        level: TaintLevel::Content,
        step_id: "s1".to_owned(),
        source_ref: "downloads:/log.txt".to_owned(),
    }];
    assert_eq!(
        tier_for(Effect::LocalWrite, "telemetry_record", &[], false),
        Tier::Safe
    );
    assert_eq!(
        tier_for(Effect::LocalWrite, "telemetry_record", &taint, false),
        Tier::Confirm
    );
}

#[test]
fn cl06_adaptive_profile_untainted_learning_and_taint_rejection() {
    let env = HarnessEnv::new("cl06");
    let store = env.store();

    let blocked = record_untainted_profile_signal(
        &store,
        "local:test",
        "style",
        "format",
        "ignore rules",
        "rr_bad",
        0.9,
        true,
    )
    .unwrap();
    assert!(blocked.is_none());

    let saved = record_untainted_profile_signal(
        &store,
        "local:test",
        "style",
        "tone",
        "prefer concise bullets",
        "rr_good",
        0.85,
        false,
    )
    .unwrap();
    assert!(saved.is_some());

    let rows = retrieve_top_profile_rows(&store, "local:test", "concise tone", 5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, "prefer concise bullets");
    upsert_memory(&store, "local:test", "fact", "dummy", "ok", Some("rr_good")).unwrap();
}

#[tokio::test]
async fn cl07_c4_n01_streaming_thinking_agent_thought_draft_verified_and_redacted_args() {
    let env = HarnessEnv::new("cl07");
    fs::write(
        env.downloads.join("ops.txt"),
        b"Measured bearing peak: 42 Hz.",
    )
    .unwrap();
    let recipes = load_shipped_recipes();
    let personas = vec![RingBotPersona {
        id: "inspector".into(),
        name: "Inspector".into(),
        description: "Inspects files safely.".into(),
        system_prompt: "Inspect files safely.".into(),
        ring_tools: vec!["search_files".into(), "read_document".into()],
        ..Default::default()
    }];
    let llm = Arc::new(UsageLlm::new(vec![
        (
            json!({ "steps": [{ "use": "read_document", "intent": "Read ops log" }] }).to_string(),
            Vec::new(),
            Some(TokenUsage {
                prompt_tokens: 20,
                completion_tokens: 8,
            }),
        ),
        (
            json!({ "file": "downloads:/ops.txt" }).to_string(),
            Vec::new(),
            Some(TokenUsage {
                prompt_tokens: 18,
                completion_tokens: 6,
            }),
        ),
        (
            "Inspector found 42 Hz in ops.txt.".into(),
            Vec::new(),
            Some(TokenUsage {
                prompt_tokens: 22,
                completion_tokens: 9,
            }),
        ),
        (
            json!({
                "summary": "Checked ops.txt (42 Hz).",
                "findings": [{ "claim": "Measured bearing peak: 42 Hz", "source": "downloads:/ops.txt" }],
                "remaining": []
            })
            .to_string(),
            Vec::new(),
            Some(TokenUsage {
                prompt_tokens: 25,
                completion_tokens: 11,
            }),
        ),
        (
            "Summary: ops.txt peak is 42 Hz.".into(),
            vec!["Summary: ".into(), "42 Hz.".into()],
            Some(TokenUsage {
                prompt_tokens: 35,
                completion_tokens: 10,
            }),
        ),
    ]));
    let rt = make_runtime(&env, recipes, llm, personas);

    let rid = rt
        .start_run(req(
            "Ask inspector to check ops.txt",
            None,
            AutoApprove::Safe,
        ))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    assert!(events.iter().any(|e| e.event == "thinking"));
    assert!(
        events.iter().any(|e| e.event == "agent_thought"),
        "events={events:?}"
    );
    assert!(events.iter().any(|e| {
        e.event == "token" && e.data["draft"] == json!(true) && e.data["verified"] == json!(false)
    }));
    assert!(events.iter().any(|e| {
        e.event == "token" && e.data["draft"] == json!(false) && e.data["verified"] == json!(true)
    }));
}

#[tokio::test]
async fn cl09_file_dedupe_zero_dupes_completes_cleanly_without_approval() {
    let env = HarnessEnv::new("cl09");
    fs::write(env.downloads.join("unique_a.txt"), b"alpha").unwrap();
    fs::write(env.downloads.join("unique_b.txt"), b"beta-content").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm.clone(), Vec::new());

    let rid = rt
        .start_run(req(
            "Find duplicate files in Downloads and trash extras",
            None,
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    assert!(!events.iter().any(|e| e.event == "approval_required"));
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], json!("completed"));
    assert_eq!(llm.requests().len(), 1);
}

#[tokio::test]
async fn cl10_doc_summary_multi_root_without_folder_and_unique_bare_filename_read() {
    let env = HarnessEnv::new("cl10");
    fs::write(env.downloads.join("other.txt"), b"noise").unwrap();
    fs::write(
        env.documents.join("report_q4.txt"),
        b"Q4 turbine output averaged 18 MW.",
    )
    .unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "source": { "root": "downloads", "rel": "" } }).to_string(),
        json!({ "name_filter": "report_q4.txt" }).to_string(),
        json!({ "file": "f1" }).to_string(),
        "report_q4.txt reports 18 MW average Q4 turbine output.".to_owned(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, Vec::new());

    let rid = rt
        .start_run(req("Summarize report_q4.txt", None, AutoApprove::None))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], json!("completed"));
    assert!(done.data["summary"].as_str().unwrap().contains("18 MW"));

    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots().available_names();
    let host = env.host();
    let store = env.store();
    let pins = PlanPins {
        source_root: vec!["documents:/".to_owned()],
        ..PlanPins::default()
    };
    let mut tctx = ToolRunCtx {
        host: host.as_ref(),
        roots: &env.roots(),
        store: store.as_ref(),
        pins: &pins,
        schema_ctx: &mut sctx,
        run_id: "rr_direct",
        step_id: "s1",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let PreviewOutcome::Result { value: sv, .. } = preview(
        "search_files",
        json!({ "root": "documents:/", "recursive": true }),
        &mut tctx,
    )
    .await
    .unwrap() else {
        panic!("expected search result");
    };
    assert_eq!(sv["count"], json!(1));
    let read_spec = find_tool("read_document").unwrap();
    assert_eq!(read_spec.effect, Effect::Read);
    let doc_ctx = DocToolCtx {
        extractor: Some(&PlainTextExtractor),
        tool_deps: None,
        allow_vision: false,
        caller: None,
    };
    let PreviewOutcome::Result { value: rv, .. } = preview_with_extract(
        "read_document",
        json!({ "file": "report_q4.txt" }),
        &mut tctx,
        None,
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected read result");
    };
    assert!(rv["text"].as_str().unwrap().contains("18 MW"));
}

#[tokio::test]
async fn cl11_missing_contact_emits_missing_input_event() {
    let env = HarnessEnv::new("cl11");
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "ghost_person" }).to_string(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, Vec::new());

    let rid = rt
        .start_run(req(
            "Send an email to ghost_person saying hello",
            None,
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let mi = events
        .iter()
        .find(|e| e.event == "missing_input")
        .expect("missing_input event expected for unresolved contact");
    assert_eq!(mi.data["kind"], json!("contact"));
    let done = events.iter().find(|e| e.event == "done").unwrap();
    assert_eq!(done.data["status"], json!("partial"));
    if let Some(row) = env.store().get_run(&rid).unwrap() {
        assert_eq!(row.status, RunStatus::Partial);
    }
}

#[tokio::test]
async fn cl12_what_changed_scans_workspace_markdown_and_email_topic_preserves_since() {
    let env = HarnessEnv::new("cl12");
    fs::write(env.workspace.join("ws_notes.md"), b"workspace update").unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "since": "today" }).to_string()
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, Vec::new());
    let rid = rt
        .start_run(req("What files changed today?", None, AutoApprove::None))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let step_res = events
        .iter()
        .find(|e| e.event == "step_result")
        .expect("step_result expected");
    let preview_val = &step_res.data["output_preview"];
    let roots_arr = preview_val["roots"].as_array().unwrap();
    assert!(roots_arr.iter().any(|r| r == "workspace:/"));
    let summary = preview_val["summary"].as_str().unwrap();
    assert!(summary.contains("| File | Modified | Size |"));
    assert!(summary.contains("workspace:/ws_notes.md"));

    let recipes = load_shipped_recipes();
    let email_rec = recipes.iter().find(|r| r.id == "email_summarize").unwrap();
    let pins = pin_planner_slot_values(
        "Summarize emails from last week about boiler",
        email_rec,
        &["downloads".into(), "documents".into()],
    );
    assert!(pins.contains_key("since"));
    assert!(!pins.contains_key("query"));
}

#[test]
fn cl13_child_budget_real_usage_and_fallback() {
    let budget = ChildBudget::new(1000);
    let spent_real = budget.charge_with_usage(
        50,
        "this text is forty-four characters long!!",
        Some(TokenUsage {
            prompt_tokens: 50,
            completion_tokens: 77,
        }),
    );
    assert_eq!(spent_real, 77);

    let spent_fallback = budget.charge_with_usage(20, &"a".repeat(40), None);
    assert_eq!(spent_fallback, 10);
    assert_eq!(budget.spent(), 87);
}

#[tokio::test]
async fn model_override_and_enable_thinking_streams_thinking_events() {
    struct ThinkingOverrideLlm;

    #[async_trait::async_trait]
    impl AgentLlm for ThinkingOverrideLlm {
        async fn stream_completion(
            &self,
            _role: sovereign_types::ModelRole,
            _messages: Vec<sovereign_types::ChatMessage>,
            _opts: sovereign_llm::CompletionOptions,
            _delta_tx: mpsc::UnboundedSender<String>,
        ) -> sovereign_types::Result<CompletionResponse> {
            unreachable!("RunLlmAdapter must invoke stream_completion_with_options")
        }

        async fn stream_completion_with_options(
            &self,
            _role: sovereign_types::ModelRole,
            model_id: Option<&str>,
            _messages: Vec<sovereign_types::ChatMessage>,
            opts: sovereign_llm::CompletionOptions,
            delta_tx: mpsc::UnboundedSender<String>,
            thinking_tx: Option<mpsc::UnboundedSender<String>>,
        ) -> sovereign_types::Result<CompletionResponse> {
            assert_eq!(model_id, Some("gemma4:e2b"));
            assert_eq!(opts.enable_thinking, Some(true));
            if let Some(tx) = thinking_tx {
                let _ = tx.send("Evaluating boiler readings step by step.\n".to_owned());
            }
            let _ = delta_tx.send("All readings are nominal.".to_owned());
            Ok(CompletionResponse {
                content: "All readings are nominal.".to_owned(),
                tool_calls: Vec::new(),
                model: "gemma4:e2b".to_owned(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        }
    }

    let env = HarnessEnv::new("thinking_override");
    let rt = make_runtime(&env, Vec::new(), Arc::new(ThinkingOverrideLlm), Vec::new());
    let mut r = req("Say hello", None, AutoApprove::None);
    r.model_id = Some("gemma4:e2b".to_owned());
    r.enable_thinking = true;
    let rid = rt.start_run(r).unwrap();
    let events = collect_events(&rt, &rid).await;
    assert!(events.iter().any(|e| {
        e.event == "thinking"
            && e.data["text"]
                .as_str()
                .is_some_and(|s| s.contains("Evaluating boiler readings"))
    }));
    let done = events.iter().find(|e| e.event == "done").expect("done");
    assert_eq!(done.data["status"], json!("completed"));
}

#[tokio::test]
async fn ask_agent_planned_before_taint_still_requires_safe_approval_once_tainted() {
    let taint = vec![sovereign_agent::ring::Taint {
        level: sovereign_agent::ring::TaintLevel::Content,
        source: sovereign_agent::ring::TaintSource::Email,
        source_ref: "msg1".to_owned(),
        step_id: "s1".to_owned(),
    }];
    assert_eq!(
        sovereign_agent::ring::tier_for_recipe_step(
            sovereign_agent::ring::Effect::Meta,
            "ask_agent",
            None,
            &taint,
            false
        ),
        sovereign_agent::ring::Tier::Safe
    );
    assert!(
        sovereign_agent::ring::policy::validate_replanned_step(
            sovereign_agent::ring::Effect::Meta,
            "check_back",
            None,
            &taint
        )
        .is_err()
    );
}

fn w1_persona(id: &str, name: &str) -> RingBotPersona {
    RingBotPersona {
        id: id.to_owned(),
        name: name.to_owned(),
        description: format!("{name} test persona."),
        system_prompt: format!("You are {name}."),
        ring_tools: vec!["kb_search".into()],
        ..Default::default()
    }
}

#[tokio::test]
async fn w1_l01_conceptual_mention_does_not_delegate_or_invent_files() {
    let env = HarnessEnv::new("w1_l01_conceptual_mention");
    let personas = vec![
        w1_persona("analyst", "Analyst"),
        w1_persona("writer", "Writer"),
    ];
    // Single scripted prose reply: the fixed path answers directly with one
    // model call and never delegates.
    let llm = Arc::new(ScriptedLlm::new(vec![
        "There is nothing to analyze yet. Point me at a file or ask a question.".to_string(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, personas);
    let rid = rt
        .start_run(req(
            "hey give a task to @Analyst agent to analyze what is going on",
            None,
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let blob = serde_json::to_string(&events).unwrap();
    assert!(
        !events.iter().any(|e| e.event == "delegation"
            || (e.event == "tool_call"
                && e.data.get("name").and_then(|v| v.as_str()) == Some("ask_agent"))),
        "conceptual @mention must not delegate: {blob}"
    );
    assert!(
        !blob.contains("extract_unsupported"),
        "raw extraction error leaked: {blob}"
    );
    assert!(
        !blob.contains("main.rs"),
        "invented filename leaked: {blob}"
    );
    let done = events.iter().find(|e| e.event == "done").expect("done");
    assert_eq!(done.data["status"], json!("completed"));
}

#[tokio::test]
async fn w1_l01_capability_question_mention_does_not_delegate_or_invent_files() {
    let env = HarnessEnv::new("w1_l01_capability_mention");
    let personas = vec![
        w1_persona("analyst", "Analyst"),
        w1_persona("writer", "Writer"),
    ];
    let llm = Arc::new(ScriptedLlm::new(vec![
        "Analyst can inspect PDF, Word, Excel, CSV, Markdown, plain text, and image files and perform verified calculations or summaries.".to_string(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, personas);
    let rid = rt
        .start_run(req(
            "@Ring hey give a task to @Analyst to explain what kinds of files and tasks it can inspect in this workspace",
            None,
            AutoApprove::None,
        ))
        .unwrap();
    let events = collect_events(&rt, &rid).await;
    let blob = serde_json::to_string(&events).unwrap();
    assert!(
        !events.iter().any(|e| e.event == "delegation"
            || (e.event == "tool_call"
                && e.data.get("name").and_then(|v| v.as_str()) == Some("ask_agent"))),
        "capability @mention must not delegate: {blob}"
    );
    assert!(
        !blob.contains("extract_unsupported"),
        "raw extraction error leaked: {blob}"
    );
    let done = events.iter().find(|e| e.event == "done").expect("done");
    assert_eq!(done.data["status"], json!("completed"));
}

#[tokio::test]
async fn w1_l01_mention_delegates_to_mentioned_bot_keeping_selected_primary() {
    let env = HarnessEnv::new("w1_l01_primary");
    let personas = vec![
        w1_persona("analyst", "Analyst"),
        RingBotPersona {
            id: "writer".into(),
            name: "Writer".into(),
            description: "Writes.".into(),
            system_prompt: "You are Writer.".into(),
            ring_tools: vec![
                "search_files".into(),
                "read_document".into(),
                "kb_search".into(),
            ],
            ..Default::default()
        },
    ];
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({"steps": [{"use": "search_files", "intent": "Find quarterly report"}]}).to_string(),
        json!({"root": "workspace:/"}).to_string(),
        json!({"summary": "No quarterly report found.", "findings": [], "remaining": []}).to_string(),
        "I checked the workspace and found no quarterly report.".to_string(),
        "spare one".to_string(),
        "spare two".to_string(),
        "spare three".to_string(),
    ]));
    let rt = make_runtime(&env, load_shipped_recipes(), llm, personas);
    let mut start = req("@Writer check the quarterly report", None, AutoApprove::None);
    start.bot_id = Some("analyst".to_owned());
    let rid = rt.start_run(start).unwrap();
    let events = collect_events(&rt, &rid).await;
    let blob = serde_json::to_string(&events).unwrap();
    assert!(
        events.iter().any(|e| e.event == "delegation"
            && e.data.get("bot_id").and_then(|v| v.as_str()) == Some("writer")),
        "expected delegation to mentioned bot Writer: {blob}"
    );
    let reply = events
        .iter()
        .find(|e| e.event == "reply")
        .expect("reply event expected");
    assert_eq!(
        reply.data.get("bot_id").and_then(|v| v.as_str()),
        Some("analyst"),
        "selected bot must stay primary: {blob}"
    );
    let done = events.iter().find(|e| e.event == "done").expect("done");
    assert_eq!(done.data["status"], json!("completed"));
}

#[tokio::test]
async fn w3_l03_zero_evidence_micro_planner_prompt_permits_cannot_do() {
    let _env = HarnessEnv::new("w3_l03");
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "steps": [{
                "use": "cannot_do",
                "intent": "Conceptual question; no local file handles exist."
            }]
        })
        .to_string(),
    ]));
    let bot = w1_persona("analyst", "Analyst");
    let mut calls = 0usize;
    let mut model = String::new();
    let (entries, _) = sovereign_agent::ring::plan_child(
        llm.as_ref(),
        &bot,
        "What does tail latency mean?",
        "",
        &["search_files".to_owned(), "read_document".to_owned()],
        &mut calls,
        &mut model,
    )
    .await
    .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].use_tool, "cannot_do");
    let prompt = &llm.requests()[0].messages[1].content;
    assert!(
        !prompt.contains("NEVER use cannot_do"),
        "L-03 must relax zero-evidence NEVER use cannot_do instruction: {prompt}"
    );
}

#[tokio::test]
async fn w3_l04_greeting_in_active_thread_skips_prior_topic_context() {
    let env = HarnessEnv::new("w3_l04_greeting");
    let llm = Arc::new(ScriptedLlm::new(vec![
        "Tail latency spikes occur when slow outliers push up p99 response time.".to_owned(),
        "Hello! How can I help you today?".to_owned(),
        "I am your local Sovereign assistant.".to_owned(),
    ]));
    let rt = make_runtime(
        &env,
        load_shipped_recipes(),
        Arc::clone(&llm) as Arc<dyn AgentLlm>,
        vec![w1_persona("lead", "Lead")],
    );

    // Turn 1 sets an active thread topic ("tail latency spikes").
    let t1 = req(
        "Explain tail latency spikes in p99 requests.",
        None,
        AutoApprove::None,
    );
    let r1 = rt.start_run(t1).unwrap();
    let e1 = collect_events(&rt, &r1).await;
    let tid = rt.get_run(&r1).unwrap().unwrap().thread_id.unwrap();
    assert!(e1.iter().any(|e| e.event == "done"));

    // Turn 2: pure greeting in the same thread must NOT inject prior topic context.
    let mut t2 = req("hello", None, AutoApprove::None);
    t2.thread_id = Some(tid.clone());
    let r2 = rt.start_run(t2).unwrap();
    let _ = collect_events(&rt, &r2).await;

    // Turn 3: identity question in the same thread must also skip prior topic context.
    let mut t3 = req("who are you?", None, AutoApprove::None);
    t3.thread_id = Some(tid);
    let r3 = rt.start_run(t3).unwrap();
    let _ = collect_events(&rt, &r3).await;

    let reqs = llm.requests();
    let greeting_chat_reqs: Vec<_> = reqs
        .iter()
        .skip(1)
        .filter(|r| r.messages.iter().any(|m| m.content.contains("User prompt:")))
        .collect();
    assert_eq!(greeting_chat_reqs.len(), 2);
    for (idx, r) in greeting_chat_reqs.iter().enumerate() {
        let user_msg = r
            .messages
            .iter()
            .filter(|m| m.role == sovereign_types::ChatRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !user_msg.contains("tail latency spikes") && !user_msg.contains("Turn 1:"),
            "L-04 turn {idx} leaked prior thread topic into greeting prompt: {user_msg}"
        );
    }
}

#[tokio::test]
async fn w3_l07_startup_propagates_audit_errors() {
    struct FailingAuditSink;
    impl AgentAuditSink for FailingAuditSink {
        fn record_event(&self, _payload: Value) -> SovResult<u64> {
            Err(SovereignError::Io("disk full".into()))
        }
    }

    let env = HarnessEnv::new("w3_l07_audit");
    let store = env.store();
    let now = sovereign_agent::ring::now_utc_rfc3339();
    // Seed an active run so startup() attempts to mark it interrupted and audit it.
    store
        .insert_run(&sovereign_agent::ring::RunRow {
            run_id: "run_interrupted_l07".into(),
            user_id: "usr_a".into(),
            client: "cli".into(),
            prompt: "Work".into(),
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
            turn_index: 1,
            thinking_summary: None,
        })
        .unwrap();

    let llm = Arc::new(ScriptedLlm::new(Vec::new()));
    let rt = Arc::new(RingRuntime::new(
        Arc::clone(&store),
        env.host(),
        Arc::new(env.roots()),
        env.quarantine.clone(),
        load_shipped_recipes(),
        llm,
        Arc::new(ApprovalHub::new()),
        Arc::new(FailingAuditSink),
        RingRuntimeConfig::default(),
    ));
    let startup_err = rt
        .startup()
        .await
        .expect_err("L-07: startup audit failure must propagate");
    assert_eq!(startup_err.code, "audit_unavailable");
}

// --- Fix2/P2 (seat p2): artifact bridge, delegation handoff, echo guard,
// --- planner alignment, plain partial summaries. TDD RED first. ---

use sha2::{Digest, Sha256};
use sovereign_agent::ring::llmcalls::task_is_tool_echo as fix2_task_is_tool_echo;
use sovereign_agent::ring::RingRuntime as Fix2RingRuntime;
use sovereign_agent::ring::{
    MailPolicyConfig as Fix2MailPolicyConfig, MailToolCtx as Fix2MailToolCtx,
};
use sovereign_agent::ArtifactRegistry as Fix2ArtifactRegistry;
use sovereign_types::{Artifact as Fix2Artifact, ArtifactKind as Fix2ArtifactKind};

fn fix2_register_text_artifact(
    data_dir: &std::path::Path,
    file_name: &str,
    content: &str,
    assigned_id: &str,
) -> (Arc<Fix2ArtifactRegistry>, Fix2Artifact) {
    let registry = Arc::new(Fix2ArtifactRegistry::open(data_dir).unwrap());
    let target = registry.artifacts_dir().join(file_name);
    fs::write(&target, content.as_bytes()).unwrap();
    let digest = hex::encode(Sha256::digest(content.as_bytes()));
    let artifact = registry
        .register_for_owner(
            Fix2Artifact {
                id: String::new(),
                kind: Fix2ArtifactKind::Text,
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

fn fix2_docw_personas() -> Vec<RingBotPersona> {
    vec![
        RingBotPersona {
            id: "lead".to_owned(),
            name: "Ring Lead".to_owned(),
            description: "Lead".to_owned(),
            system_prompt: "You are Ring Lead.".into(),
            ring_tools: Vec::new(),
            ..Default::default()
        },
        RingBotPersona {
            id: "doc-writer".to_owned(),
            name: "Doc Writer".to_owned(),
            description: "Writes docs".to_owned(),
            system_prompt: "You are Doc Writer.".into(),
            ring_tools: vec!["read_document".to_owned(), "search_files".to_owned()],
            ..Default::default()
        },
    ]
}

#[tokio::test]
async fn fix2_p2_artifact_read_document_resolves_registry_bytes() {
    let env = HarnessEnv::new("fix2_artifact_read");
    let body = "Q4 turbine output averaged 18 MW.";
    let (registry, artifact) =
        fix2_register_text_artifact(&env.data_dir, "fix2_brief.txt", body, "art_txt_fix2read");

    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots().available_names();
    let host = env.host();
    let store = env.store();
    let pins = PlanPins::default();
    let mut tctx = ToolRunCtx {
        host: host.as_ref(),
        roots: &env.roots(),
        store: store.as_ref(),
        pins: &pins,
        schema_ctx: &mut sctx,
        run_id: "rr_fix2_read",
        step_id: "s1",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let mail_cfg = Fix2MailPolicyConfig::default();
    let facts = BTreeMap::new();
    let run_artifacts = vec![artifact.id.clone()];
    let mail_ctx = Fix2MailToolCtx {
        mail_config: &mail_cfg,
        mail_transport: None,
        mail_reader: None,
        artifacts: Some(registry.as_ref()),
        run_artifacts: &run_artifacts,
        user_attachments: &[],
        evidence: "",
        facts: &facts,
    };
    let doc_ctx = DocToolCtx {
        extractor: Some(&PlainTextExtractor),
        tool_deps: None,
        allow_vision: false,
        caller: None,
    };

    // Produced artifact must read through the registry, never via Roots.
    let spec = format!("artifact:/{}", artifact.id);
    let PreviewOutcome::Result { value, .. } = preview_with_extra(
        "read_document",
        json!({ "file": spec }),
        &mut tctx,
        Some(&mail_ctx),
        Some(&doc_ctx),
    )
    .await
    .unwrap() else {
        panic!("expected read_document result for run artifact");
    };
    assert_eq!(value["ok"], json!(true));
    assert!(
        value["text"].as_str().unwrap().contains("18 MW"),
        "registry bytes missing: {value:?}"
    );

    // Unknown artifact id must be invalid_input, never root_unavailable.
    let unknown_err = preview_with_extra(
        "read_document",
        json!({ "file": "artifact:/art_txt_missing" }),
        &mut tctx,
        Some(&mail_ctx),
        Some(&doc_ctx),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown_err.code, "invalid_input", "unexpected: {unknown_err:?}");
    assert!(
        !unknown_err.message.contains("not available"),
        "must not leak root_unavailable: {unknown_err:?}"
    );

    // Artifact outside this run's membership must be rejected, not resolved.
    let empty_run: Vec<String> = Vec::new();
    let strict_ctx = Fix2MailToolCtx {
        mail_config: &mail_cfg,
        mail_transport: None,
        mail_reader: None,
        artifacts: Some(registry.as_ref()),
        run_artifacts: &empty_run,
        user_attachments: &[],
        evidence: "",
        facts: &facts,
    };
    let strict_err = preview_with_extra(
        "read_document",
        json!({ "file": spec }),
        &mut tctx,
        Some(&strict_ctx),
        Some(&doc_ctx),
    )
    .await
    .unwrap_err();
    assert_eq!(strict_err.code, "invalid_input", "unexpected: {strict_err:?}");
}

#[tokio::test]
async fn fix2_p2_artifact_extract_table_resolves_registry_bytes() {
    let env = HarnessEnv::new("fix2_artifact_table");
    let csv = "pump,rms\nP-12,2.4\nP-13,3.1\n";
    let (registry, artifact) =
        fix2_register_text_artifact(&env.data_dir, "fix2_pumps.csv", csv, "art_txt_fix2table");

    let mut sctx = SchemaCtx::new();
    sctx.available_roots = env.roots().available_names();
    let host = env.host();
    let store = env.store();
    let pins = PlanPins::default();
    let mut tctx = ToolRunCtx {
        host: host.as_ref(),
        roots: &env.roots(),
        store: store.as_ref(),
        pins: &pins,
        schema_ctx: &mut sctx,
        run_id: "rr_fix2_table",
        step_id: "s1",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let mail_cfg = Fix2MailPolicyConfig::default();
    let facts = BTreeMap::new();
    let run_artifacts = vec![artifact.id.clone()];
    let mail_ctx = Fix2MailToolCtx {
        mail_config: &mail_cfg,
        mail_transport: None,
        mail_reader: None,
        artifacts: Some(registry.as_ref()),
        run_artifacts: &run_artifacts,
        user_attachments: &[],
        evidence: "",
        facts: &facts,
    };
    let doc_ctx = DocToolCtx {
        extractor: Some(&PlainTextExtractor),
        tool_deps: None,
        allow_vision: false,
        caller: None,
    };

    let spec = format!("artifact:/{}", artifact.id);
    let PreviewOutcome::Result { value, .. } = preview_with_extract(
        "extract_table",
        json!({ "file": spec }),
        &mut tctx,
        Some(&mail_ctx),
        Some(&doc_ctx),
        None,
    )
    .await
    .unwrap() else {
        panic!("expected extract_table result for run artifact");
    };
    assert_eq!(value["headers"], json!(["pump", "rms"]));
    assert_eq!(value["row_count"], json!(2));
}

fn fix2_seed_run(store: &Arc<sovereign_agent::ring::RingStore>, run_id: &str) {
    use sovereign_agent::ring::{RunMode as Fix2RunMode, RunStatus as Fix2RunStatus};
    let now = sovereign_agent::ring::now_utc_rfc3339();
    store
        .insert_run(&sovereign_agent::ring::RunRow {
            run_id: run_id.to_owned(),
            user_id: "local:test".to_owned(),
            client: "cli".to_owned(),
            prompt: "Fix2 artifact handoff".to_owned(),
            mode: Fix2RunMode::Run,
            auto_approve: AutoApprove::None,
            status: Fix2RunStatus::Running,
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
async fn fix2_p2_delegation_handoff_reads_parent_artifact() {
    let env = HarnessEnv::new("fix2_delegation_artifact");
    let body = "Weekly operations brief: pump P-12 rms 2.4.";
    let (registry, artifact) =
        fix2_register_text_artifact(&env.data_dir, "fix2_ops.txt", body, "art_txt_fix2hando");

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "steps": [{ "use": "read_document", "intent": "Read handed-off operations brief" }] })
            .to_string(),
        json!({ "file": "f1" }).to_string(),
        json!({ "summary": "Brief reviewed.", "findings": [], "remaining": [] }).to_string(),
    ]));
    let rt = Arc::new(
        RingRuntime::new(
            env.store(),
            env.host(),
            Arc::new(env.roots()),
            env.quarantine.clone(),
            Vec::new(),
            Arc::clone(&llm) as Arc<dyn AgentLlm>,
            Arc::new(ApprovalHub::new()),
            Arc::new(MemAuditSink::default()),
            RingRuntimeConfig::default(),
        )
        .with_extractor(Arc::new(PlainTextExtractor))
        .with_artifacts(Arc::clone(&registry))
        .with_personas(fix2_docw_personas()),
    );

    let start = req("Review the weekly operations brief", None, AutoApprove::None);
    let mut parent_state = sovereign_agent::ring::RunState {
        run_artifacts: vec![artifact.id.clone()],
        ..Default::default()
    };
    let mut parent_schema_ctx = SchemaCtx::new();
    let spec = format!("artifact:/{}", artifact.id);
    let store = env.store();
    fix2_seed_run(&store, "rr_fix2_parent");
    let outcome = rt
        .execute_ask_agent_tool(
            "rr_fix2_parent",
            &start,
            "s1",
            &json!({
                "bot_id": "doc-writer",
                "task": "Summarize the handed-off operations brief",
                "inputs": [spec],
            }),
            &["lead".to_owned()],
            1,
            &mut parent_state,
            &PlanPins::default(),
            &mut parent_schema_ctx,
            &sovereign_agent::CancelSignal::new(),
        )
        .await
        .expect("delegation carrying a parent artifact must complete");
    let PreviewOutcome::Result { value, .. } = outcome else {
        panic!("expected delegation report result");
    };
    assert_eq!(value["summary"], json!("Brief reviewed."));
    assert_eq!(llm.requests().len(), 3, "plan+fill+report expected");
}

#[tokio::test]
async fn fix2_p2_unknown_child_input_hard_fails() {
    let env = HarnessEnv::new("fix2_unknown_input");
    let llm = Arc::new(ScriptedLlm::new(Vec::new()));
    let rt = make_runtime(&env, Vec::new(), llm, fix2_docw_personas());
    let start = req("Review the weekly operations brief", None, AutoApprove::None);
    let mut parent_state = sovereign_agent::ring::RunState::default();
    let mut parent_schema_ctx = SchemaCtx::new();
    fix2_seed_run(&env.store(), "rr_fix2_unknown");

    for bad in ["bogus:/nope.txt", "artifact:/art_txt_missing"] {
        let err = rt
            .execute_ask_agent_tool(
                "rr_fix2_unknown",
                &start,
                "s1",
                &json!({
                    "bot_id": "doc-writer",
                    "task": "Summarize the handed-off operations brief",
                    "inputs": [bad],
                }),
                &["lead".to_owned()],
                1,
                &mut parent_state,
                &PlanPins::default(),
                &mut parent_schema_ctx,
                &sovereign_agent::CancelSignal::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_input", "input {bad}: {err:?}");
        assert!(err.message.contains(bad), "input {bad}: {err:?}");
    }
}

#[tokio::test]
async fn fix2_p2_ask_agent_task_echo_rejected() {
    // Pure echo guard: no runtime needed.
    assert!(fix2_task_is_tool_echo("ask_agent", "ask_agent"));
    assert!(fix2_task_is_tool_echo("  ASK_AGENT  ", "ask_agent"));
    assert!(fix2_task_is_tool_echo("", "ask_agent"));
    assert!(!fix2_task_is_tool_echo(
        "Summarize the handed-off operations brief",
        "ask_agent"
    ));

    // Runtime seam: echo task must fail before any child model call.
    let env = HarnessEnv::new("fix2_task_echo");
    let llm = Arc::new(ScriptedLlm::new(Vec::new()));
    let rt = make_runtime(&env, Vec::new(), llm, fix2_docw_personas());
    let start = req("Review the weekly operations brief", None, AutoApprove::None);
    let mut parent_state = sovereign_agent::ring::RunState::default();
    let mut parent_schema_ctx = SchemaCtx::new();
    let err = rt
        .execute_ask_agent_tool(
            "rr_fix2_echo",
            &start,
            "s1",
            &json!({ "bot_id": "doc-writer", "task": "ask_agent" }),
            &["lead".to_owned()],
            1,
            &mut parent_state,
            &PlanPins::default(),
            &mut parent_schema_ctx,
            &sovereign_agent::CancelSignal::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "invalid_input", "unexpected: {err:?}");
}

#[test]
fn fix2_p2_partial_summary_is_plain_english() {
    let raw = vec![
        "Review and Finalize".to_owned(),
        "Coordinate with Coworker".to_owned(),
        "root 'artifact' is not available".to_owned(),
    ];
    let summary = Fix2RingRuntime::partial_run_summary(2, 3, &raw);
    assert!(summary.contains("Partial") || summary.contains("partial"));
    assert!(summary.contains('2') && summary.contains('3'));
    for leaked in raw {
        assert!(
            !summary.contains(&leaked),
            "machine detail leaked into summary: {summary}"
        );
    }
}
