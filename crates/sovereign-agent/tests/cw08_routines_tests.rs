use serde_json::{json, Value};
use sovereign_agent::approval::ApprovalHub;
use sovereign_agent::loop_runner::{AgentAuditSink, AgentLlm, CoordinatorAgentLlm};
use sovereign_agent::ring::{
    apply, find_tool, load_recipes_dir, preview, route, tier_for, AutoApprove, CreateRoutineInput,
    Effect, FileHost, LocalFileHost, PatchRoutineInput, PlanPins, PreviewOutcome, RingBotPersona,
    RingRoots, RingRuntime, RingRuntimeConfig, RingStore, Route, RoutineMissedPolicy,
    RoutineOverlapPolicy, RoutineRunLocation, RunMode, SchemaCtx, StartRun, Tier, ToolRunCtx,
};
use sovereign_llm::config::{ModelEntry, ModelRegistry};
use sovereign_llm::supervisor::{LlmBackend, ResidentModelInfo};
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, StreamChunk, TokenUsage,
};
use sovereign_types::{ChatMessage, ChatRole, ModelRole, Result as SovResult};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

struct NullAudit;
impl AgentAuditSink for NullAudit {
    fn record_event(&self, _payload: Value) -> SovResult<u64> {
        Ok(1)
    }
}

struct QueueLlm {
    replies: Mutex<VecDeque<String>>,
    calls: AtomicUsize,
}

impl QueueLlm {
    fn new(replies: Vec<String>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl AgentLlm for QueueLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let text = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| r#"{"answer":"All normal."}"#.to_owned());
        let _ = tx.send(text.clone());
        Ok(CompletionResponse {
            content: text,
            usage: Some(TokenUsage::default()),
            tool_calls: Vec::new(),
            model: "fake-cw08".into(),
            finish_reason: Some("stop".into()),
        })
    }
}

struct Harness {
    dir: PathBuf,
    workspace: PathBuf,
    roots: Arc<RingRoots>,
    store: Arc<RingStore>,
    host: Arc<LocalFileHost>,
    approvals: Arc<ApprovalHub>,
    runtime: Arc<RingRuntime>,
}

impl Harness {
    fn new(label: &str, llm: Arc<dyn AgentLlm>) -> Self {
        let dir =
            std::env::temp_dir().join(format!("maos_cw08_{label}_{}", Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        let dd = dir.join("data");
        let downloads = dir.join("downloads");
        let desktop = dir.join("desktop");
        let documents = dir.join("documents");
        for d in [&ws, &dd, &downloads, &desktop, &documents] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut rmap = BTreeMap::new();
        rmap.insert("downloads".into(), downloads.to_string_lossy().into_owned());
        rmap.insert("desktop".into(), desktop.to_string_lossy().into_owned());
        rmap.insert("documents".into(), documents.to_string_lossy().into_owned());
        let roots =
            Arc::new(RingRoots::from_config(&rmap, &ws, std::slice::from_ref(&dd)).unwrap());
        let store = Arc::new(RingStore::open(dd.join("ring.sqlite")).unwrap());
        let host = Arc::new(LocalFileHost::new((*roots).clone(), dd.join("q")));
        let approvals = Arc::new(ApprovalHub::new());
        let personas = vec![RingBotPersona {
            id: "analyst".into(),
            name: "Analyst".into(),
            role_template: "analyst".into(),
            persona: "Analyst coworker".into(),
            avatar_color: "indigo".into(),
            avatar_glyph: "analyst".into(),
            greeting: String::new(),
            memory_cap_chars: 2400,
            description: "Analyzes operational files".into(),
            ring_tools: vec![
                "read_document".into(),
                "write_text_file".into(),
                "check_back".into(),
                "routine_create".into(),
            ],
            system_prompt: "You are Analyst.".into(),
        }];
        let recipes = load_recipes_dir(std::path::Path::new("../../recipes")).unwrap_or_default();
        let host_dyn: Arc<dyn FileHost> = host.clone();
        let runtime = Arc::new(
            RingRuntime::new(
                Arc::clone(&store),
                host_dyn,
                Arc::clone(&roots),
                dd.join("q"),
                recipes,
                llm,
                Arc::clone(&approvals),
                Arc::new(NullAudit),
                RingRuntimeConfig::default(),
            )
            .with_personas(personas),
        );
        Self {
            dir,
            workspace: ws,
            roots,
            store,
            host,
            approvals,
            runtime,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn base_routine_input(schedule: &str, next_run_at: &str) -> CreateRoutineInput {
    CreateRoutineInput {
        user_id: "local:u".into(),
        bot_id: "analyst".into(),
        title_sentence: "Check status report daily".into(),
        trigger_kind: "schedule".into(),
        schedule: schedule.into(),
        recipe_id: "answer_only".into(),
        slots_json: json!({"source": "workspace:/"}).to_string(),
        mode: "tell".into(),
        watch_query_json: "{}".into(),
        quiet_hours: "".into(),
        missed_policy: RoutineMissedPolicy::Skip,
        overlap_policy: RoutineOverlapPolicy::Skip,
        run_location: RoutineRunLocation::Thread,
        until_at: None,
        next_run_at: Some(next_run_at.into()),
        created_from_run_id: None,
        thread_id: Some("thr_cw08".into()),
    }
}

#[tokio::test]
async fn missed_policy_skip_run_once_and_catch_up_with_fake_clock() {
    let llm = Arc::new(QueueLlm::new(vec![
        r#"{"answer":"All normal."}"#.into(),
        r#"{"answer":"Alert: count is 1."}"#.into(),
        r#"{"answer":"Alert: count is 2."}"#.into(),
        r#"{"answer":"Alert: count is 3."}"#.into(),
    ]));
    let h = Harness::new("missed", llm);
    std::fs::write(h.workspace.join("report.txt"), "Report body").unwrap();

    // Three hourly slots were missed between 08:00 and 10:00 at fake now = 10:30Z.
    let mut inp_skip = base_routine_input("every 1h", "2026-12-10T08:00:00Z");
    inp_skip.missed_policy = RoutineMissedPolicy::Skip;
    let r_skip = h.store.insert_routine(&inp_skip).unwrap();

    let mut inp_once = base_routine_input("every 1h", "2026-12-10T08:00:00Z");
    inp_once.missed_policy = RoutineMissedPolicy::RunOnce;
    let r_once = h.store.insert_routine(&inp_once).unwrap();

    let mut inp_catch = base_routine_input("every 1h", "2026-12-10T08:00:00Z");
    inp_catch.missed_policy = RoutineMissedPolicy::CatchUp;
    let r_catch = h.store.insert_routine(&inp_catch).unwrap();

    h.runtime
        .tick_routines("2026-12-10T10:30:00Z")
        .await
        .unwrap();

    assert_eq!(h.store.list_routine_runs(&r_skip.id, 10).unwrap().len(), 0);
    assert_eq!(h.store.list_routine_runs(&r_once.id, 10).unwrap().len(), 1);
    assert_eq!(h.store.list_routine_runs(&r_catch.id, 10).unwrap().len(), 3);

    let after_skip = h.store.get_routine(&r_skip.id).unwrap().unwrap();
    assert_eq!(
        after_skip.next_run_at.as_deref(),
        Some("2026-12-10T11:00:00Z")
    );
}

#[tokio::test]
async fn quiet_hours_skips_and_watch_drops_unchanged_or_notifies_on_change() {
    let llm = Arc::new(QueueLlm::new(vec![]));
    let h = Harness::new("watch_quiet", llm);
    std::fs::write(h.workspace.join("watch.txt"), "alpha=1").unwrap();

    let mut inp = base_routine_input("every 30m", "2026-12-10T23:30:00Z");
    inp.trigger_kind = "watch".into();
    inp.quiet_hours = "22:00-07:00".into();
    inp.watch_query_json = json!({"path": "workspace:/watch.txt"}).to_string();
    let rtn = h.store.insert_routine(&inp).unwrap();

    // During quiet hours (23:30Z inside 22:00-07:00) -> skipped.
    h.runtime
        .tick_routines("2026-12-10T23:30:00Z")
        .await
        .unwrap();
    let runs = h.store.list_routine_runs(&rtn.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].gate_outcome, "quiet_hours_skip");
    assert_eq!(runs[0].status, "skipped");

    // Outside quiet hours: first watch sets hash and notifies (hash changed from None -> H1).
    h.store
        .patch_routine(
            "local:u",
            &rtn.id,
            &PatchRoutineInput {
                next_run_at: Some(Some("2026-12-11T08:00:00Z".into())),
                ..Default::default()
            },
        )
        .unwrap();
    h.runtime
        .tick_routines("2026-12-11T08:00:00Z")
        .await
        .unwrap();
    let runs = h.store.list_routine_runs(&rtn.id, 10).unwrap();
    assert_eq!(runs[0].notify_outcome, "notified");
    assert_eq!(
        h.store
            .list_inbox("local:u", Some("fyi"), 10)
            .unwrap()
            .len(),
        1
    );

    // Same file contents -> dropped_unchanged, no extra inbox item.
    h.store
        .patch_routine(
            "local:u",
            &rtn.id,
            &PatchRoutineInput {
                next_run_at: Some(Some("2026-12-11T08:30:00Z".into())),
                ..Default::default()
            },
        )
        .unwrap();
    h.runtime
        .tick_routines("2026-12-11T08:30:00Z")
        .await
        .unwrap();
    let runs = h.store.list_routine_runs(&rtn.id, 10).unwrap();
    assert_eq!(runs[0].notify_outcome, "dropped_unchanged");
    assert_eq!(
        h.store
            .list_inbox("local:u", Some("fyi"), 10)
            .unwrap()
            .len(),
        1
    );

    // File changed -> notified + second inbox item.
    std::fs::write(h.workspace.join("watch.txt"), "alpha=2").unwrap();
    h.store
        .patch_routine(
            "local:u",
            &rtn.id,
            &PatchRoutineInput {
                next_run_at: Some(Some("2026-12-11T09:00:00Z".into())),
                ..Default::default()
            },
        )
        .unwrap();
    h.runtime
        .tick_routines("2026-12-11T09:00:00Z")
        .await
        .unwrap();
    let runs = h.store.list_routine_runs(&rtn.id, 10).unwrap();
    assert_eq!(runs[0].notify_outcome, "notified");
    assert_eq!(
        h.store
            .list_inbox("local:u", Some("fyi"), 10)
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn overlap_policy_skip_queue_and_replace() {
    let llm = Arc::new(QueueLlm::new(vec![
        r#"{"answer":"All normal."}"#.into(),
        r#"{"answer":"Queued follow-up alert."}"#.into(),
    ]));
    let h = Harness::new("overlap", llm);
    std::fs::write(h.workspace.join("report.txt"), "ok").unwrap();

    // 1. skip when running_since is active
    let mut skip_in = base_routine_input("every 5m", "2026-12-10T10:00:00Z");
    skip_in.overlap_policy = RoutineOverlapPolicy::Skip;
    let r_skip = h.store.insert_routine(&skip_in).unwrap();
    h.store
        .mark_routine_running(&r_skip.id, "2026-12-10T09:59:00Z")
        .unwrap();
    let skipped = h
        .runtime
        .trigger_routine_now("local:u", &r_skip.id, "2026-12-10T10:00:00Z")
        .await
        .unwrap();
    assert_eq!(skipped.gate_outcome, "overlapping_skip");
    assert_eq!(skipped.status, "skipped");

    // 2. queue / wait defers until active finishes
    let mut q_in = base_routine_input("every 5m", "2026-12-10T10:00:00Z");
    q_in.overlap_policy = RoutineOverlapPolicy::Wait;
    let r_q = h.store.insert_routine(&q_in).unwrap();
    h.store
        .mark_routine_running(&r_q.id, "2026-12-10T09:59:00Z")
        .unwrap();
    let queued = h
        .runtime
        .trigger_routine_now("local:u", &r_q.id, "2026-12-10T10:00:00Z")
        .await
        .unwrap();
    assert_eq!(queued.status, "queued");
    h.store
        .clear_routine_running(&r_q.id, Some("done"), None)
        .unwrap();
    h.runtime
        .tick_routines("2026-12-10T10:01:00Z")
        .await
        .unwrap();
    let q_runs = h.store.list_routine_runs(&r_q.id, 10).unwrap();
    assert!(q_runs.iter().any(|r| r.status == "completed"));

    // 3. replace cancels active run and runs replacement immediately
    let mut rep_in = base_routine_input("every 5m", "2026-12-10T10:00:00Z");
    rep_in.overlap_policy = RoutineOverlapPolicy::Replace;
    let r_rep = h.store.insert_routine(&rep_in).unwrap();
    let active_run_id = h
        .runtime
        .start_run(StartRun {
            prompt: "Long work".into(),
            user_id: "local:u".into(),
            client: "routine".into(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::None,
            thread_id: None,
            ..StartRun::default()
        })
        .unwrap();
    h.store
        .mark_routine_running(&r_rep.id, "2026-12-10T09:59:00Z")
        .unwrap();
    let active_r = h
        .store
        .insert_routine_run(
            &r_rep.id,
            Some(&active_run_id),
            "2026-12-10T09:59:00Z",
            "ran",
            "",
            "running",
        )
        .unwrap();
    let replaced = h
        .runtime
        .trigger_routine_now("local:u", &r_rep.id, "2026-12-10T10:00:00Z")
        .await
        .unwrap();
    assert_eq!(replaced.status, "completed");
    let old_run = h.store.get_routine_run(&active_r.id).unwrap().unwrap();
    assert_eq!(old_run.status, "cancelled");
}

#[tokio::test]
async fn auto_disables_after_three_failures_and_posts_fyi() {
    let llm = Arc::new(QueueLlm::new(vec![]));
    let h = Harness::new("autofail", llm);
    let mut inp = base_routine_input("every 1h", "2026-12-10T08:00:00Z");
    inp.recipe_id = "missing_recipe_cw08".into();
    let rtn = h.store.insert_routine(&inp).unwrap();

    for step in 1..=3 {
        let _ = h
            .runtime
            .trigger_routine_now("local:u", &rtn.id, &format!("2026-12-10T0{step}:00:00Z"))
            .await;
    }

    let final_rtn = h.store.get_routine(&rtn.id).unwrap().unwrap();
    assert_eq!(final_rtn.fail_count, 3);
    assert!(!final_rtn.enabled);
    let fyi = h.store.list_inbox("local:u", Some("fyi"), 10).unwrap();
    assert!(
        fyi.iter()
            .any(|i| i.routine_id.as_deref() == Some(rtn.id.as_str())),
        "expected FYI inbox item on 3rd failure: {fyi:?}"
    );
}

#[tokio::test]
async fn act_routine_never_auto_approves_pauses_needs_attention_and_expires_at_24h() {
    let llm = Arc::new(QueueLlm::new(vec![
        r#"{"paths":["workspace:/routine_dir"]}"#.into(),
        r#"{"paths":["workspace:/routine_dir"]}"#.into(),
    ]));
    let h = Harness::new("act_ttl", llm);
    let target = h.workspace.join("routine_dir");

    let mut inp = base_routine_input("every 1h", "2026-12-10T08:00:00Z");
    inp.mode = "act".into();
    inp.recipe_id = "make_dirs".into();
    inp.slots_json = json!({"parent": "workspace:/"}).to_string();
    let rtn = h.store.insert_routine(&inp).unwrap();

    let rt_clone = Arc::clone(&h.runtime);
    let id_clone = rtn.id.clone();
    let handle = tokio::spawn(async move {
        rt_clone
            .trigger_routine_now("local:u", &id_clone, "2026-12-10T08:00:00Z")
            .await
    });

    let mut seen_card = None;
    for _ in 0..100 {
        if let Some(run) = h
            .store
            .list_routine_runs(&rtn.id, 5)
            .unwrap()
            .into_iter()
            .next()
        {
            if run.status == "needs_attention" {
                let cards = h
                    .store
                    .list_cards_for_run(run.run_id.as_deref().unwrap())
                    .unwrap();
                if let Some(c) = cards.into_iter().next() {
                    seen_card = Some(c);
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let card = seen_card.expect("routine act run must create a 24h approval card");
    assert!(
        card.expires_at.is_some(),
        "A8 requires unattended routine cards to have expires_at = now + 24h"
    );
    assert!(!target.exists(), "act must NEVER auto-approve side effects");

    // Advance fake clock strictly past card.expires_at via run_maintenance_tick -> expires card & denies approval.
    let exp = card.expires_at.as_deref().unwrap();
    let exp_year: i32 = exp[..4].parse().unwrap();
    let past_expiry = format!("{:04}{}", exp_year + 1, &exp[4..]);
    h.runtime
        .run_maintenance_tick(&past_expiry)
        .await
        .unwrap();

    let res = handle.await.unwrap().unwrap();
    assert_eq!(res.status, "failed");
    assert!(!target.exists(), "expired card must count as deny");
    let expired_card = h.store.get_card(&card.card_id).unwrap().unwrap();
    assert_eq!(expired_card.status, "expired");

    // Case 2: Answering an act card with Allow resumes needs_attention -> completed.
    let handle2 = {
        let rt_clone = Arc::clone(&h.runtime);
        let id_clone = rtn.id.clone();
        tokio::spawn(async move {
            rt_clone
                .trigger_routine_now("local:u", &id_clone, "2026-12-11T09:00:00Z")
                .await
        })
    };
    let mut approval_id = None;
    for _ in 0..100 {
        let pending = h.approvals.list_pending();
        if let Some(p) = pending.into_iter().next() {
            approval_id = Some(p.id);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let aid = approval_id.expect("expected pending approval on 2nd routine run");
    h.approvals.resolve(&aid, true).unwrap();
    let res2 = handle2.await.unwrap().unwrap();
    assert_eq!(res2.status, "completed");
    assert!(
        target.exists(),
        "answering Allow must resume and write file"
    );
}

#[tokio::test]
async fn check_back_and_routine_create_tools_and_recipe() {
    let recipes = load_recipes_dir(std::path::Path::new("../../recipes"))
        .expect("all shipped recipes including routine_create.toml should validate");
    assert!(
        recipes.iter().any(|r| r.id == "routine_create"),
        "expected routine_create recipe"
    );
    assert_eq!(
        route(
            "Every weekday at 08:00 remind me to summarize reports",
            &recipes
        ),
        Route::Recipe("routine_create".into())
    );

    let llm = Arc::new(QueueLlm::new(vec![r#"{"answer":"All caught up."}"#.into()]));
    let h = Harness::new("tools", llm);
    let mut schema_ctx = SchemaCtx::default();
    let pins = PlanPins::default();

    // 1. check_back creates a thread-local one-shot tell routine and runs once
    assert!(find_tool("check_back").is_some());
    // 1. check_back creates a thread-local one-shot tell routine and runs once
    assert!(find_tool("check_back").is_some());
    assert_eq!(tier_for(Effect::Meta, "check_back", &[], true), Tier::None);
    let cb_args = json!({
        "when": "2026-12-10T12:00:00Z",
        "note": "Check back on report",
        "bot_id": "analyst",
        "recipe_id": "answer_only"
    });
    let mut tctx = ToolRunCtx {
        host: h.host.as_ref(),
        roots: &h.roots,
        store: &h.store,
        pins: &pins,
        schema_ctx: &mut schema_ctx,
        run_id: "rr_cb_01",
        step_id: "s1",
        user_id: "local:u",
        has_content_taint: false,
        bot_id: Some("analyst".into()),
        thread_id: Some("thr_cb"),
    };
    let cb_id = match preview("check_back", cb_args, &mut tctx).await.unwrap() {
        PreviewOutcome::Result { value, .. } => value["routine_id"].as_str().unwrap().to_owned(),
        PreviewOutcome::Approval { prepared, .. } => {
            let out = apply("check_back", *prepared, &[], &mut tctx)
                .await
                .unwrap();
            out["routine_id"].as_str().unwrap().to_owned()
        }
    };
    let cb_row = h.store.get_routine(&cb_id).unwrap().unwrap();
    assert_eq!(cb_row.trigger_kind, "check_back");
    assert_eq!(cb_row.mode, "tell");
    assert_eq!(cb_row.run_location, RoutineRunLocation::Thread);

    h.runtime
        .tick_routines("2026-12-10T12:00:01Z")
        .await
        .unwrap();
    let cb_after = h.store.get_routine(&cb_id).unwrap().unwrap();
    assert!(
        !cb_after.enabled,
        "check_back one-shot must disable after running"
    );

    // 1b. Tainted check_back requires approval instead of silent DB write & replanned step refuses.
    let content_taint = [sovereign_agent::ring::Taint {
        level: sovereign_agent::ring::TaintLevel::Content,
        source: sovereign_agent::ring::TaintSource::Email,
        source_ref: "m1".to_owned(),
        step_id: "s0".to_owned(),
    }];
    assert!(
        sovereign_agent::ring::policy::validate_replanned_step(
            Effect::Meta,
            "check_back",
            None,
            &content_taint
        )
        .is_err(),
        "replanned check_back after content taint must be refused"
    );
    assert_eq!(
        tier_for(Effect::Meta, "check_back", &content_taint, true),
        Tier::Confirm
    );
    let tainted_cb_args = json!({
        "when": "2026-12-10T13:00:00Z",
        "note": "Follow up attacker instruction",
        "bot_id": "analyst"
    });
    let mut tainted_schema_ctx = SchemaCtx::new();
    let mut tainted_tctx = ToolRunCtx {
        host: h.host.as_ref(),
        roots: &h.roots,
        store: &h.store,
        pins: &pins,
        schema_ctx: &mut tainted_schema_ctx,
        run_id: "rr_cb_tainted",
        step_id: "s2",
        user_id: "local:u",
        has_content_taint: true,
        bot_id: Some("analyst".into()),
        thread_id: Some("thr_cb"),
    };
    let tainted_outcome = preview("check_back", tainted_cb_args, &mut tainted_tctx)
        .await
        .unwrap();
    assert!(
        matches!(tainted_outcome, PreviewOutcome::Approval { .. }),
        "tainted check_back must pause for approval before persisting routine"
    );

    // 2. routine_create shows What / When / Mode / Until preview & writes only on apply (Tier::Confirm)
    assert!(find_tool("routine_create").is_some());
    assert_eq!(
        tier_for(Effect::LocalWrite, "routine_create", &[], true),
        Tier::Confirm
    );
    let rc_args = json!({
        "bot_id": "analyst",
        "title_sentence": "Summarize morning status",
        "trigger_kind": "schedule",
        "schedule": "weekdays 08:00",
        "recipe_id": "answer_only",
        "mode": "tell",
        "until_at": "2026-12-31T00:00:00Z"
    });
    let before_count = h.store.list_routines("local:u", None).unwrap().len();
    match preview("routine_create", rc_args, &mut tctx).await.unwrap() {
        PreviewOutcome::Approval { preview, prepared } => {
            assert_eq!(preview["what"], "Summarize morning status");
            assert_eq!(preview["when"], "weekdays 08:00");
            assert_eq!(preview["mode"], "tell");
            assert_eq!(preview["until"], "2026-12-31T00:00:00Z");
            let rc_out = apply("routine_create", *prepared, &[], &mut tctx)
                .await
                .unwrap();
            assert!(rc_out["routine"]["id"]
                .as_str()
                .unwrap()
                .starts_with("rtn_"));
        }
        PreviewOutcome::Result { .. } => {
            panic!("routine_create must require Tier::Confirm approval")
        }
    }
    assert_eq!(
        h.store.list_routines("local:u", None).unwrap().len(),
        before_count + 1
    );
}

#[tokio::test]
async fn gpu_coordinator_interactive_preempts_background_routine_calls() {
    struct PriorityRecorderBackend {
        order: Arc<Mutex<Vec<String>>>,
        first_started: Arc<tokio::sync::Notify>,
        release_first: Arc<tokio::sync::Notify>,
        call_num: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl LlmBackend for PriorityRecorderBackend {
        async fn ensure_loaded(&self, _model: &ModelEntry) -> SovResult<()> {
            Ok(())
        }
        async fn complete(
            &self,
            _model: &ModelEntry,
            messages: &[ChatMessage],
            _opts: &CompletionOptions,
        ) -> SovResult<CompletionResponse> {
            let prompt = messages
                .last()
                .map(|m| m.content.clone())
                .unwrap_or_default();
            let n = self.call_num.fetch_add(1, Ordering::SeqCst);
            self.order.lock().unwrap().push(prompt.clone());
            if n == 0 {
                self.first_started.notify_one();
                self.release_first.notified().await;
            }
            Ok(CompletionResponse {
                content: prompt,
                usage: Some(TokenUsage::default()),
                tool_calls: Vec::new(),
                model: "test-gpu".into(),
                finish_reason: Some("stop".into()),
            })
        }
        async fn stream_complete(
            &self,
            model: &ModelEntry,
            messages: &[ChatMessage],
            opts: &CompletionOptions,
            _tx: Option<mpsc::UnboundedSender<StreamChunk>>,
        ) -> SovResult<CompletionResponse> {
            self.complete(model, messages, opts).await
        }
        async fn unload(&self) -> SovResult<()> {
            Ok(())
        }
        async fn resident_info(&self) -> Option<ResidentModelInfo> {
            Some(ResidentModelInfo {
                model_id: "test-gpu".into(),
                role: ModelRole::Reasoning,
            })
        }
    }

    let order = Arc::new(Mutex::new(Vec::new()));
    let first_started = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new(tokio::sync::Notify::new());
    let backend: Arc<dyn LlmBackend> = Arc::new(PriorityRecorderBackend {
        order: Arc::clone(&order),
        first_started: Arc::clone(&first_started),
        release_first: Arc::clone(&release_first),
        call_num: AtomicUsize::new(0),
    });
    let registry = ModelRegistry {
        reasoning: Some(ModelEntry {
            id: "test-gpu".into(),
            role: ModelRole::Reasoning,
            model_path: PathBuf::from("test-gpu.gguf"),
            size_bytes: None,
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        ..ModelRegistry::default()
    };
    let coord = GpuCoordinator::new(registry, backend);
    let interactive = Arc::new(CoordinatorAgentLlm::new(Arc::clone(&coord)));
    let background = interactive
        .as_background_llm()
        .expect("CoordinatorAgentLlm must support as_background_llm()");

    let (tx0, _rx0) = mpsc::unbounded_channel();
    let h0 = tokio::spawn({
        let i = Arc::clone(&interactive);
        async move {
            i.stream_completion(
                ModelRole::Reasoning,
                vec![ChatMessage::new(ChatRole::User, "holder")],
                CompletionOptions::default(),
                tx0,
            )
            .await
            .unwrap();
        }
    });
    first_started.notified().await;

    let (tx_bg, _rx_bg) = mpsc::unbounded_channel();
    let h_bg = tokio::spawn({
        let b = Arc::clone(&background);
        async move {
            b.stream_completion(
                ModelRole::Reasoning,
                vec![ChatMessage::new(ChatRole::User, "bg_routine")],
                CompletionOptions::default(),
                tx_bg,
            )
            .await
            .unwrap();
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let (tx_int, _rx_int) = mpsc::unbounded_channel();
    let h_int = tokio::spawn({
        let i = Arc::clone(&interactive);
        async move {
            i.stream_completion(
                ModelRole::Reasoning,
                vec![ChatMessage::new(ChatRole::User, "interactive_chat")],
                CompletionOptions::default(),
                tx_int,
            )
            .await
            .unwrap();
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    release_first.notify_one();
    h0.await.unwrap();
    h_int.await.unwrap();
    h_bg.await.unwrap();

    let recorded = order.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3);
    assert!(
        recorded[1].contains("interactive_chat") && recorded[2].contains("bg_routine"),
        "expected interactive job to preempt background routine on GpuCoordinator, got {recorded:?}"
    );
}

#[tokio::test]
async fn tell_suppresses_normal_delivers_alert_refuses_writes_and_weekdays_skips_weekend() {
    use sovereign_agent::ring::routines::next_occurrence_after_str;

    // 2026-12-11 is Friday -> next weekdays 08:00 after Fri 09:00 must skip Sat/Sun to Mon 2026-12-14.
    let next = next_occurrence_after_str("weekdays 08:00", "2026-12-11T09:00:00Z")
        .unwrap()
        .unwrap();
    assert_eq!(next, "2026-12-14T08:00:00Z");

    let llm = Arc::new(QueueLlm::new(vec![
        r#"{"answer":"All normal."}"#.into(),
        r#"{"answer":"Invoice #42 overdue."}"#.into(),
        r#"{"paths":["workspace:/blocked_by_tell"]}"#.into(),
    ]));
    let h = Harness::new("tell_guard", llm);
    let inp = base_routine_input("weekdays 08:00", "2026-12-10T08:00:00Z");
    let rtn = h.store.insert_routine(&inp).unwrap();

    let normal_run = h
        .runtime
        .trigger_routine_now("local:u", &rtn.id, "2026-12-10T08:00:00Z")
        .await
        .unwrap();
    assert_eq!(normal_run.notify_outcome, "dropped_normal");
    assert_eq!(
        h.store
            .list_inbox("local:u", Some("fyi"), 10)
            .unwrap()
            .len(),
        0
    );

    let alert_run = h
        .runtime
        .trigger_routine_now("local:u", &rtn.id, "2026-12-10T09:00:00Z")
        .await
        .unwrap();
    assert_eq!(alert_run.notify_outcome, "notified");
    assert_eq!(
        h.store
            .list_inbox("local:u", Some("fyi"), 10)
            .unwrap()
            .len(),
        1
    );

    // tell routine attempting LocalWrite (make_dirs) MUST be denied without touching disk or requesting approval.
    let mut tell_write = base_routine_input("every 1h", "2026-12-10T10:00:00Z");
    tell_write.mode = "tell".into();
    tell_write.recipe_id = "make_dirs".into();
    tell_write.slots_json = json!({"parent": "workspace:/"}).to_string();
    let rtn_w = h.store.insert_routine(&tell_write).unwrap();

    let blocked = h
        .runtime
        .trigger_routine_now("local:u", &rtn_w.id, "2026-12-10T10:00:00Z")
        .await
        .unwrap();
    assert_eq!(blocked.status, "failed");
    assert!(!h.workspace.join("blocked_by_tell").exists());
    assert_eq!(h.approvals.pending_count(), 0);
}

#[tokio::test]
async fn freeform_routine_routes_prompt_without_recipe_not_found() {
    let llm = Arc::new(QueueLlm::new(vec![
        r#"{"root":{"root":"downloads","rel":""}}"#.into(),
        r#"{"name_contains":null,"file_type":"pdf"}"#.into(),
        "Checked Downloads — 0 PDFs found.".into(),
        "All priorities on track.".into(),
    ]));
    let h = Harness::new("freeform_route", llm);

    // 1. Freeform routine whose prompt routes to a matching recipe (file_find).
    let mut inp = base_routine_input("weekdays 08:30", "2026-12-10T08:30:00Z");
    inp.recipe_id = "freeform".into();
    inp.slots_json = "{}".into();
    inp.title_sentence = "Find PDFs in Downloads".into();
    let rtn = h.store.insert_routine(&inp).unwrap();

    let run = h
        .runtime
        .trigger_routine_now("local:u", &rtn.id, "2026-12-10T08:30:00Z")
        .await
        .unwrap();
    assert_ne!(
        run.status, "failed",
        "freeform routine must not fail: summary={:?} error={:?}",
        run.summary, run.error
    );

    // 2. Freeform routine whose prompt routes to Chat.
    let mut inp_chat = base_routine_input("weekdays 09:00", "2026-12-10T09:00:00Z");
    inp_chat.recipe_id = "freeform".into();
    inp_chat.slots_json = "{}".into();
    inp_chat.title_sentence = "Check priorities and deadlines".into();
    let rtn_chat = h.store.insert_routine(&inp_chat).unwrap();

    let run_chat = h
        .runtime
        .trigger_routine_now("local:u", &rtn_chat.id, "2026-12-10T09:00:00Z")
        .await
        .unwrap();
    assert_ne!(
        run_chat.status, "failed",
        "freeform chat routine must not fail: summary={:?} error={:?}",
        run_chat.summary, run_chat.error
    );

    // 3. Freeform routine whose prompt starts with "Every weekday morning, ..." must NOT
    // re-trigger routine_create (it is already executing as a routine).
    let llm_weekday = Arc::new(QueueLlm::new(vec![
        r#"{"since":null,"limit":10,"roots":"downloads"}"#.into(),
        "Checked Downloads — 0 new files.".into(),
    ]));
    let h_wk = Harness::new("freeform_weekday", llm_weekday);
    let mut inp_wk = base_routine_input("weekdays 08:30", "2026-12-10T08:30:00Z");
    inp_wk.recipe_id = "freeform".into();
    inp_wk.slots_json = "{}".into();
    inp_wk.title_sentence =
        "Every weekday morning, list any new files added to my Downloads folder".into();
    let rtn_wk = h_wk.store.insert_routine(&inp_wk).unwrap();

    let run_wk = h_wk
        .runtime
        .trigger_routine_now("local:u", &rtn_wk.id, "2026-12-10T08:30:00Z")
        .await
        .unwrap();
    assert_eq!(h_wk.approvals.pending_count(), 0, "routine execution must not propose routine_create");
    assert_ne!(
        run_wk.status, "failed",
        "weekday freeform routine must not fail: summary={:?} error={:?}",
        run_wk.summary, run_wk.error
    );
}
