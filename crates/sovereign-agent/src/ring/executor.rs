use crate::approval::{ApprovalHub, ApprovalOutcome, CancelSignal};
use crate::loop_runner::{AgentAuditSink, AgentLlm};
use crate::ring::fsops::{self, undo_journal, UndoResult};
use crate::ring::llmcalls::{call_prose, fill_args, fill_slots};
use crate::ring::policy::tier_for_recipe_step;
use crate::ring::recipe::{render_args_map, render_string, Recipe, SlotDef, TemplateCtx};
use crate::ring::roots::RingRoots;
use crate::ring::router::{route, Route};
use crate::ring::store::RingStore;
use crate::ring::tools::{
    find_tool, preview, PreparedAction, PreviewOutcome, SchemaCtx, ToolRunCtx,
};
use crate::ring::types::{
    now_utc_rfc3339, ApprovalId, AutoApprove, DecisionExtras, DoneStatus, Effect, JournalRow, Plan,
    PlanId, PlanPins, PlanSource, PlanStep, RingError, RingEvent, RingResult, RunId, RunMode,
    RunRow, RunState, RunStatus, StepStatus, Tier,
};
use crate::ring::FileHost;
use chrono::{Duration as ChronoDuration, Local, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_safety::{canonical_json, redact_value};
use sovereign_types::ApprovalRequest;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone)]
pub struct RingRuntimeConfig {
    pub approval_timeout_secs: u64,
    pub undo_retention_days: u32,
    pub max_plan_steps: usize,
    pub default_model_name: String,
}

impl Default for RingRuntimeConfig {
    fn default() -> Self {
        Self {
            approval_timeout_secs: 300,
            undo_retention_days: 14,
            max_plan_steps: 8,
            default_model_name: "qwen2.5-7b-instruct".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartRun {
    pub prompt: String,
    pub attachments: Vec<String>,
    pub mode: RunMode,
    pub auto_approve: AutoApprove,
    pub user_id: String,
    pub client: String,
}

pub struct RingRuntime {
    pub store: Arc<RingStore>,
    pub host: Arc<dyn FileHost>,
    pub roots: Arc<RingRoots>,
    pub quarantine_dir: PathBuf,
    pub recipes: Vec<Recipe>,
    pub llm: Arc<dyn AgentLlm>,
    pub approvals: Arc<ApprovalHub>,
    pub audit: Arc<dyn AgentAuditSink>,
    pub config: RingRuntimeConfig,
    broadcasters: Mutex<HashMap<String, broadcast::Sender<RingEvent>>>,
    cancel_signals: Mutex<HashMap<String, CancelSignal>>,
    decision_extras: Mutex<HashMap<String, DecisionExtras>>,
}

impl RingRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<RingStore>,
        host: Arc<dyn FileHost>,
        roots: Arc<RingRoots>,
        quarantine_dir: PathBuf,
        recipes: Vec<Recipe>,
        llm: Arc<dyn AgentLlm>,
        approvals: Arc<ApprovalHub>,
        audit: Arc<dyn AgentAuditSink>,
        config: RingRuntimeConfig,
    ) -> Self {
        Self {
            store,
            host,
            roots,
            quarantine_dir,
            recipes,
            llm,
            approvals,
            audit,
            config,
            broadcasters: Mutex::new(HashMap::new()),
            cancel_signals: Mutex::new(HashMap::new()),
            decision_extras: Mutex::new(HashMap::new()),
        }
    }

    pub async fn startup(&self) -> RingResult<()> {
        let interrupted_ids = self.store.mark_interrupted_on_startup()?;
        for run_id in interrupted_ids {
            if let Ok(Some(run)) = self.store.get_run(&run_id) {
                let _ = self.audit.record_event(json!({
                    "kind": "ring_run_interrupted",
                    "run_id": run.run_id,
                    "user": run.user_id,
                    "client": run.client,
                }));
            }
        }
        fsops::reconcile_after_crash(self.host.as_ref(), &self.store, &self.quarantine_dir).await?;
        fsops::purge_expired(
            &self.store,
            &self.quarantine_dir,
            self.config.undo_retention_days,
        )
        .await?;
        Ok(())
    }

    pub fn set_decision_extras(&self, approval_id: &str, extras: DecisionExtras) {
        if let Ok(mut guard) = self.decision_extras.lock() {
            guard.insert(approval_id.to_owned(), extras);
        }
    }

    fn take_decision_extras(&self, approval_id: &str) -> DecisionExtras {
        self.decision_extras
            .lock()
            .ok()
            .and_then(|mut g| g.remove(approval_id))
            .unwrap_or_default()
    }

    pub fn start_run(self: &Arc<Self>, req: StartRun) -> RingResult<String> {
        let prompt = req.prompt.trim().to_owned();
        if prompt.is_empty() || prompt.chars().count() > 4000 {
            return Err(RingError::invalid_input(
                "prompt must be 1..=4000 characters",
            ));
        }
        if let Some(active) = self.store.find_active_run_for_user(&req.user_id)? {
            return Err(RingError::new(
                "run_active",
                format!("active run '{}'", active.run_id),
            ));
        }

        let run_id = RunId::new().0;
        let now = now_utc_rfc3339();
        let state_json = serde_json::to_string(&RunState {
            model_used: self.config.default_model_name.clone(),
            ..RunState::default()
        })
        .map_err(|e| RingError::internal(format!("failed serializing initial state: {e}")))?;

        let row = RunRow {
            run_id: run_id.clone(),
            user_id: req.user_id.clone(),
            client: req.client.clone(),
            prompt: prompt.clone(),
            mode: req.mode,
            auto_approve: req.auto_approve,
            status: RunStatus::Running,
            route_kind: None,
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: Some(state_json),
            summary: None,
            created_at: now.clone(),
            updated_at: now,
            finished_at: None,
        };
        self.store.insert_run(&row)?;

        let cancel = CancelSignal::new();
        let (btx, _) = broadcast::channel(256);
        self.register_run_channels(&run_id, btx, cancel.clone());

        let rt = Arc::clone(self);
        let spawned_id = run_id.clone();
        let normalized_req = StartRun { prompt, ..req };
        tokio::spawn(async move {
            rt.execute_run(spawned_id, normalized_req, cancel, false)
                .await;
        });

        Ok(run_id)
    }

    pub fn resume(self: &Arc<Self>, run_id: &str, user_id: &str) -> RingResult<()> {
        let run = self.store.get_run(run_id)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
        })?;
        if run.user_id != user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        if run.status != RunStatus::Interrupted {
            return Err(RingError::new(
                "not_resumable",
                format!(
                    "run '{run_id}' status is '{}' (expected 'interrupted')",
                    run.status.as_str()
                ),
            ));
        }
        if let Some(active) = self.store.find_active_run_for_user(user_id)? {
            return Err(RingError::new(
                "run_active",
                format!("active run '{}'", active.run_id),
            ));
        }

        self.audit
            .record_event(json!({
                "kind": "ring_run_resumed",
                "run_id": run.run_id,
                "user": run.user_id,
                "client": run.client,
            }))
            .map_err(RingError::from)?;

        self.store
            .update_run_status(run_id, RunStatus::Running, None, None)?;

        let cancel = CancelSignal::new();
        let (btx, _) = broadcast::channel(256);
        self.register_run_channels(run_id, btx, cancel.clone());

        let req = StartRun {
            prompt: run.prompt,
            attachments: Vec::new(),
            mode: run.mode,
            auto_approve: run.auto_approve,
            user_id: run.user_id,
            client: run.client,
        };
        let rt = Arc::clone(self);
        let owned_id = run_id.to_owned();
        tokio::spawn(async move {
            rt.execute_run(owned_id, req, cancel, true).await;
        });

        Ok(())
    }

    pub fn cancel(&self, run_id: &str, user_id: &str) -> RingResult<()> {
        let run = self.store.get_run(run_id)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{run_id}' not found"))
        })?;
        if run.user_id != user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        if matches!(
            run.status,
            RunStatus::Completed | RunStatus::Partial | RunStatus::Failed | RunStatus::Cancelled
        ) {
            return Err(RingError::new(
                "run_finished",
                format!("run '{run_id}' is already finished"),
            ));
        }

        if let Ok(guard) = self.cancel_signals.lock() {
            if let Some(sig) = guard.get(run_id) {
                sig.cancel();
                return Ok(());
            }
        }

        // Interrupted run not currently running on a task: mark cancelled directly.
        self.audit
            .record_event(json!({
                "kind": "ring_run_cancelled",
                "run_id": run.run_id,
                "user": run.user_id,
                "client": run.client,
            }))
            .map_err(RingError::from)?;
        self.store.update_run_status(
            run_id,
            RunStatus::Cancelled,
            Some("Run cancelled."),
            Some(&now_utc_rfc3339()),
        )?;
        Ok(())
    }

    pub fn subscribe(
        &self,
        run_id: &str,
        after_seq: i64,
    ) -> RingResult<mpsc::UnboundedReceiver<RingEvent>> {
        if self.store.get_run(run_id)?.is_none() {
            return Err(RingError::not_found(
                "run_not_found",
                format!("run '{run_id}' not found"),
            ));
        }

        // Subscribe before reading SQLite so no live event is missed between replay and tail.
        let mut maybe_rx = self
            .broadcasters
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).map(|tx| tx.subscribe()));

        let replay = self.store.list_events_after(run_id, after_seq)?;
        let (out_tx, out_rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            let mut last_seq = after_seq;
            let mut saw_terminal = false;
            for ev in replay {
                if ev.seq > last_seq {
                    last_seq = ev.seq;
                }
                if ev.event == "done" || ev.event == "error" {
                    saw_terminal = true;
                }
                if out_tx.send(ev).is_err() {
                    return;
                }
            }
            if saw_terminal {
                return;
            }
            let Some(ref mut rx) = maybe_rx else {
                return;
            };
            while let Ok(ev) = rx.recv().await {
                if ev.seq > 0 && ev.seq <= last_seq {
                    continue;
                }
                if ev.seq > last_seq {
                    last_seq = ev.seq;
                }
                let is_terminal = ev.event == "done" || ev.event == "error";
                if out_tx.send(ev).is_err() {
                    return;
                }
                if is_terminal {
                    break;
                }
            }
        });

        Ok(out_rx)
    }

    pub async fn undo(&self, journal_id: &str, user_id: &str) -> RingResult<UndoResult> {
        self.audit
            .record_event(json!({
                "kind": "ring_undo",
                "run_id": "",
                "user": user_id,
                "client": "api",
                "phase": "intent",
                "journal_id": journal_id,
            }))
            .map_err(RingError::from)?;

        let res = undo_journal(self.host.as_ref(), &self.store, journal_id, user_id).await?;

        self.audit
            .record_event(json!({
                "kind": "ring_undo",
                "run_id": "",
                "user": user_id,
                "client": "api",
                "journal_id": res.journal_id,
                "undone": res.undone,
                "failed_count": res.failed.len(),
            }))
            .map_err(RingError::from)?;

        Ok(res)
    }

    pub fn list_undo(&self, user_id: &str) -> RingResult<Vec<JournalRow>> {
        self.store.list_undoable_journals(user_id)
    }

    pub fn get_run(&self, run_id: &str) -> RingResult<Option<RunRow>> {
        self.store.get_run(run_id)
    }

    pub fn list_runs(
        &self,
        user_id: &str,
        status: Option<RunStatus>,
        limit: usize,
    ) -> RingResult<Vec<RunRow>> {
        self.store.list_runs(user_id, status, limit)
    }

    fn register_run_channels(
        &self,
        run_id: &str,
        btx: broadcast::Sender<RingEvent>,
        cancel: CancelSignal,
    ) {
        if let Ok(mut g) = self.broadcasters.lock() {
            g.insert(run_id.to_owned(), btx);
        }
        if let Ok(mut g) = self.cancel_signals.lock() {
            g.insert(run_id.to_owned(), cancel);
        }
    }

    fn cleanup_run_channels(&self, run_id: &str) {
        if let Ok(mut g) = self.broadcasters.lock() {
            g.remove(run_id);
        }
        if let Ok(mut g) = self.cancel_signals.lock() {
            g.remove(run_id);
        }
    }

    fn broadcast(&self, run_id: &str, ev: RingEvent) {
        if let Ok(g) = self.broadcasters.lock() {
            if let Some(tx) = g.get(run_id) {
                let _ = tx.send(ev);
            }
        }
    }

    fn emit_persisted(&self, run_id: &str, name: &str, data: Value) -> RingResult<RingEvent> {
        let ev = self.store.append_event(run_id, name, &data)?;
        self.broadcast(run_id, ev.clone());
        Ok(ev)
    }

    fn emit_checkpoint(
        &self,
        run_id: &str,
        status: RunStatus,
        plan: &Plan,
        state: &RunState,
        step_id: &str,
    ) -> RingResult<()> {
        let plan_json = serde_json::to_string(plan)
            .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
        let state_json = serde_json::to_string(state)
            .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
        let ev = self
            .store
            .commit_checkpoint(run_id, status, &plan_json, &state_json, step_id)?;
        self.broadcast(run_id, ev);
        Ok(())
    }

    fn record_audit(
        &self,
        run_id: &str,
        user: &str,
        client: &str,
        kind: &str,
        extra: Value,
    ) -> RingResult<u64> {
        let mut obj = match extra {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        obj.insert("kind".into(), json!(kind));
        obj.insert("run_id".into(), json!(run_id));
        obj.insert("user".into(), json!(user));
        obj.insert("client".into(), json!(client));

        self.audit
            .record_event(Value::Object(obj))
            .map_err(|_| RingError::new("audit_unavailable", "audit sink unavailable"))
    }

    fn fail_run(&self, run_id: &str, code: &str, message: &str) {
        let _ = self.store.update_run_status(
            run_id,
            RunStatus::Failed,
            Some(message),
            Some(&now_utc_rfc3339()),
        );
        let _ = self.emit_persisted(
            run_id,
            "error",
            json!({
                "run_id": run_id,
                "code": code,
                "message": message,
            }),
        );
    }

    async fn execute_run(
        self: Arc<Self>,
        run_id: String,
        req: StartRun,
        cancel: CancelSignal,
        is_resume: bool,
    ) {
        let started_at = Instant::now();
        if let Err(err) = self
            .execute_run_inner(&run_id, &req, &cancel, is_resume, started_at)
            .await
        {
            self.fail_run(&run_id, err.code, &err.message);
        }
        self.cleanup_run_channels(&run_id);
    }

    async fn execute_run_inner(
        &self,
        run_id: &str,
        req: &StartRun,
        cancel: &CancelSignal,
        is_resume: bool,
        started_at: Instant,
    ) -> RingResult<()> {
        let mut state: RunState;
        let mut plan: Plan;
        let recipe: Recipe;

        if !is_resume {
            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_run_started",
                json!({
                    "prompt": req.prompt,
                    "mode": req.mode.as_str(),
                    "auto_approve": req.auto_approve.as_str(),
                }),
            )?;

            self.emit_persisted(
                run_id,
                "run_started",
                json!({
                    "run_id": run_id,
                    "user": req.user_id,
                    "client": req.client,
                    "prompt": req.prompt,
                    "mode": req.mode.as_str(),
                    "ts": now_utc_rfc3339(),
                }),
            )?;

            state = RunState {
                model_used: self.config.default_model_name.clone(),
                ..RunState::default()
            };

            match route(&req.prompt, &self.recipes) {
                Route::Refusal(msg) => {
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_policy_denied",
                        json!({
                            "step_id": "",
                            "tool": "",
                            "rule": "safety_refusal",
                            "detail": msg,
                        }),
                    )?;
                    return Err(RingError::policy_denied(msg));
                }
                Route::Planner(candidates) => {
                    self.store.update_run_route(run_id, "planner", None)?;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_route",
                        json!({ "route": "planner", "recipes": candidates }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "route",
                        json!({
                            "run_id": run_id,
                            "kind": "planner",
                            "recipes": candidates,
                            "family": "files",
                        }),
                    )?;
                    let msg = "This needs more than one kind of step; multi-step planning arrives in a later build.";
                    return self
                        .finish_done(
                            run_id,
                            req,
                            DoneStatus::Partial,
                            msg,
                            vec![msg.to_owned()],
                            &state,
                            started_at,
                        )
                        .await;
                }
                Route::Chat => {
                    self.store.update_run_route(run_id, "chat", None)?;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_route",
                        json!({ "route": "chat", "recipes": [] }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "route",
                        json!({
                            "run_id": run_id,
                            "kind": "chat",
                            "recipes": [],
                            "family": "chat",
                        }),
                    )?;
                    let mems = self.store.list_memory_rows(&req.user_id, 5)?;
                    let mut mem_ctx = String::new();
                    for (k, key, val) in mems {
                        mem_ctx.push_str(&format!("[{k}] {key}: {val}\n"));
                    }
                    let (tok_tx, mut tok_rx) = mpsc::unbounded_channel::<String>();
                    let rt_id = run_id.to_owned();
                    let forward = tokio::spawn({
                        let mut rx_vec = Vec::new();
                        async move {
                            while let Some(d) = tok_rx.recv().await {
                                rx_vec.push(d);
                            }
                            rx_vec
                        }
                    });
                    let summary = call_prose(
                        self.llm.as_ref(),
                        &req.prompt,
                        &state.facts,
                        &mem_ctx,
                        tok_tx,
                        &mut state.model_calls,
                        &mut state.model_used,
                    )
                    .await?;
                    if let Ok(deltas) = forward.await {
                        for d in deltas {
                            self.broadcast(
                                &rt_id,
                                RingEvent {
                                    seq: 0,
                                    ts: now_utc_rfc3339(),
                                    run_id: rt_id.clone(),
                                    event: "token".into(),
                                    data: json!({ "run_id": rt_id, "delta": d, "step_id": "chat" }),
                                },
                            );
                        }
                    }
                    return self
                        .finish_done(
                            run_id,
                            req,
                            DoneStatus::Completed,
                            &summary,
                            Vec::new(),
                            &state,
                            started_at,
                        )
                        .await;
                }
                Route::Recipe(recipe_id) => {
                    recipe = self
                        .recipes
                        .iter()
                        .find(|r| r.id == recipe_id)
                        .cloned()
                        .ok_or_else(|| RingError::internal("routed recipe vanished"))?;

                    self.store
                        .update_run_route(run_id, "recipe", Some(&recipe.id))?;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_route",
                        json!({ "route": "recipe", "recipes": [&recipe.id] }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "route",
                        json!({
                            "run_id": run_id,
                            "kind": "recipe",
                            "recipes": [&recipe.id],
                            "family": recipe.family,
                        }),
                    )?;

                    if recipe.steps.len() > self.config.max_plan_steps {
                        return Err(RingError::new(
                            "plan_too_long",
                            format!(
                                "recipe '{}' has {} steps, max is {}",
                                recipe.id,
                                recipe.steps.len(),
                                self.config.max_plan_steps
                            ),
                        ));
                    }

                    // Phase 1: pinned slots from user prompt ONLY, before any tool runs (C8.2, S3).
                    let available_roots = self.roots.available_names();
                    let pinned_raw = fill_slots(
                        self.llm.as_ref(),
                        &recipe,
                        &req.prompt,
                        &available_roots,
                        true,
                        None,
                        &mut state.model_calls,
                        &mut state.model_used,
                    )
                    .await?;

                    let mut slot_values: BTreeMap<String, Value> = BTreeMap::new();
                    let mut missing_required_msg: Option<String> = None;

                    for (sname, sdef) in &recipe.slots {
                        if sdef.pin.is_some() {
                            let val = resolve_slot_value(
                                sname,
                                sdef,
                                pinned_raw.get(sname),
                                &mut missing_required_msg,
                            );
                            slot_values.insert(sname.clone(), val);
                        }
                    }

                    let mut pins = PlanPins::default();
                    for (sname, sdef) in &recipe.slots {
                        if let Some(pin_kind) = sdef.pin.as_deref() {
                            if let Some(Value::String(s)) = slot_values.get(sname) {
                                match pin_kind {
                                    "source_root" => pins.source_root.push(s.clone()),
                                    "dest_root" => pins.dest_root.push(s.clone()),
                                    "recipient" => pins.recipients.push(s.clone()),
                                    _ => {}
                                }
                            }
                        }
                    }

                    state.slots.insert("a".into(), slot_values.clone());

                    let today_str = Local::now().format("%Y-%m-%d").to_string();
                    let mut steps = Vec::with_capacity(recipe.steps.len());
                    for rstep in &recipe.steps {
                        let effect = find_tool(&rstep.tool)
                            .map(|t| t.effect)
                            .unwrap_or(Effect::Read);
                        let tier = tier_for_recipe_step(
                            effect,
                            &rstep.tool,
                            Some(&recipe.id),
                            &state.taint,
                            true,
                        );
                        let title = render_best_effort_title(
                            &rstep.title,
                            &slot_values,
                            &recipe.slots,
                            &req.user_id,
                            &today_str,
                        );
                        steps.push(PlanStep {
                            id: format!("a.{}", rstep.id),
                            recipe: Some(recipe.id.clone()),
                            tool: rstep.tool.clone(),
                            title,
                            agent: rstep.agent.clone().unwrap_or_else(|| "lead".to_owned()),
                            effect,
                            tier,
                            args: Value::Object(
                                rstep
                                    .args
                                    .iter()
                                    .map(|(k, v)| (k.clone(), v.clone()))
                                    .collect(),
                            ),
                            fill: rstep.fill.clone(),
                            status: if missing_required_msg.is_some() {
                                StepStatus::Skipped
                            } else {
                                StepStatus::Pending
                            },
                        });
                    }

                    plan = Plan {
                        plan_id: PlanId::new().0,
                        run_id: run_id.to_owned(),
                        revision: 1,
                        source: PlanSource::Recipe,
                        goal: req.prompt.clone(),
                        pins,
                        steps,
                    };

                    let audit_steps: Vec<Value> = plan
                        .steps
                        .iter()
                        .map(|s| {
                            json!({
                                "id": s.id,
                                "tool": s.tool,
                                "effect": s.effect,
                                "tier": s.tier,
                            })
                        })
                        .collect();
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_plan",
                        json!({
                            "plan_id": plan.plan_id,
                            "revision": plan.revision,
                            "source": "recipe",
                            "pins": plan.pins,
                            "steps": audit_steps,
                        }),
                    )?;
                    self.emit_persisted(run_id, "plan", json!({ "run_id": run_id, "plan": plan }))?;
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, "plan")?;

                    if let Some(need_msg) = missing_required_msg {
                        state.remaining.push(need_msg.clone());
                        return self
                            .finish_done(
                                run_id,
                                req,
                                DoneStatus::Partial,
                                &need_msg,
                                state.remaining.clone(),
                                &state,
                                started_at,
                            )
                            .await;
                    }
                }
            }
        } else {
            let run = self
                .store
                .get_run(run_id)?
                .ok_or_else(|| RingError::not_found("run_not_found", "run disappeared"))?;
            let plan_json = run
                .plan_json
                .as_deref()
                .ok_or_else(|| RingError::new("not_resumable", "interrupted run has no plan"))?;
            plan = serde_json::from_str(plan_json)
                .map_err(|e| RingError::internal(format!("corrupt plan_json: {e}")))?;
            state = run
                .state_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| RingError::internal(format!("corrupt state_json: {e}")))?
                .unwrap_or_default();

            let recipe_id = run
                .recipe_id
                .or_else(|| plan.steps.first().and_then(|s| s.recipe.clone()))
                .ok_or_else(|| RingError::new("not_resumable", "run has no recipe_id"))?;
            recipe = self
                .recipes
                .iter()
                .find(|r| r.id == recipe_id)
                .cloned()
                .ok_or_else(|| RingError::internal("recipe missing for resume"))?;

            // Any step that was waiting for approval returns to pending so it asks again (A6).
            for s in &mut plan.steps {
                if s.status == StepStatus::WaitingApproval || s.status == StepStatus::Running {
                    s.status = StepStatus::Pending;
                }
            }
        }

        // Phase 2: Other (non-pinned) slots just before the first pending step runs (C8.2).
        let has_unfilled_non_pinned = recipe.slots.iter().any(|(name, def)| {
            def.pin.is_none()
                && !state
                    .slots
                    .get("a")
                    .map(|m| m.contains_key(name))
                    .unwrap_or(false)
        });
        if has_unfilled_non_pinned {
            let available_roots = self.roots.available_names();
            let other_raw = fill_slots(
                self.llm.as_ref(),
                &recipe,
                &req.prompt,
                &available_roots,
                false,
                None,
                &mut state.model_calls,
                &mut state.model_used,
            )
            .await?;

            let mut missing_required_msg: Option<String> = None;
            let entry = state.slots.entry("a".into()).or_default();
            for (sname, sdef) in &recipe.slots {
                if sdef.pin.is_none() {
                    let val = resolve_slot_value(
                        sname,
                        sdef,
                        other_raw.get(sname),
                        &mut missing_required_msg,
                    );
                    entry.insert(sname.clone(), val);
                }
            }

            if let Some(need_msg) = missing_required_msg {
                for s in &mut plan.steps {
                    if s.status == StepStatus::Pending {
                        s.status = StepStatus::Skipped;
                    }
                }
                state.remaining.push(need_msg.clone());
                return self
                    .finish_done(
                        run_id,
                        req,
                        DoneStatus::Partial,
                        &need_msg,
                        state.remaining.clone(),
                        &state,
                        started_at,
                    )
                    .await;
            }
        }

        let mut schema_ctx = SchemaCtx {
            handles: state.handles.clone(),
            next_handle: state.next_handle,
            from_model_fill: false,
        };

        let today_str = Local::now().format("%Y-%m-%d").to_string();

        for step_idx in 0..plan.steps.len() {
            if cancel.is_cancelled() {
                return self
                    .handle_cancelled(run_id, req, &plan, &state, started_at)
                    .await;
            }

            let cur_status = plan.steps[step_idx].status;
            if matches!(
                cur_status,
                StepStatus::Done
                    | StepStatus::Skipped
                    | StepStatus::SkippedDryRun
                    | StepStatus::Denied
                    | StepStatus::Failed
            ) {
                continue;
            }

            let recipe_step = recipe
                .steps
                .iter()
                .find(|rs| format!("a.{}", rs.id) == plan.steps[step_idx].id)
                .cloned()
                .ok_or_else(|| RingError::internal("plan step missing from recipe"))?;

            plan.steps[step_idx].status = StepStatus::Running;

            let slots_map = state.slots.get("a").cloned().unwrap_or_default();
            let tctx = TemplateCtx {
                slots: &slots_map,
                slot_defs: &recipe.slots,
                step_outputs: &state.step_outputs,
                facts: &state.facts,
                run_user: &req.user_id,
                run_date: &today_str,
            };

            let step_id = plan.steps[step_idx].id.clone();
            let tool_name = plan.steps[step_idx].tool.clone();
            let step_title = render_string(&recipe_step.title, &tctx)
                .unwrap_or_else(|_| plan.steps[step_idx].title.clone());
            plan.steps[step_idx].title = step_title.clone();

            let mut rendered_args = match render_args_map(&recipe_step.args, &tctx) {
                Ok(v) => v,
                Err(e) => {
                    return self
                        .record_step_failure(
                            run_id,
                            req,
                            &mut plan,
                            &mut state,
                            step_idx,
                            &recipe_step,
                            &e,
                            started_at,
                        )
                        .await;
                }
            };

            if recipe.id == "what_changed" && tool_name == "search_files" {
                if let Some(since_val) =
                    rendered_args.get("modified_after").and_then(|v| v.as_str())
                {
                    if let Some(date_str) = since_enum_to_date(since_val) {
                        if let Some(obj) = rendered_args.as_object_mut() {
                            obj.insert("modified_after".into(), Value::String(date_str));
                        }
                    }
                }
            }

            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_step_started",
                json!({
                    "step_id": step_id,
                    "tool": tool_name,
                    "agent_path": [plan.steps[step_idx].agent],
                    "args": redact_value(&rendered_args).sanitized,
                }),
            )?;
            self.emit_persisted(
                run_id,
                "step_started",
                json!({
                    "run_id": run_id,
                    "step_id": step_id,
                    "tool": tool_name,
                    "title": step_title,
                    "agent_path": [plan.steps[step_idx].agent],
                    "attempt": 1,
                }),
            )?;

            // Check C7 rule 1: if a fill step needs file handles and none exist -> skipped ("nothing to do").
            if !recipe_step.fill.is_empty()
                && matches!(
                    tool_name.as_str(),
                    "move_files" | "copy_files" | "rename_files" | "trash_files"
                )
                && schema_ctx.handles.is_empty()
            {
                plan.steps[step_idx].status = StepStatus::Skipped;
                state.remaining.push(format!("{step_title}: nothing to do"));
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_step_result",
                    json!({
                        "step_id": step_id,
                        "tool": tool_name,
                        "status": "skipped",
                        "artifact_ids": [],
                        "taint_added": [],
                        "error": Value::Null,
                    }),
                )?;
                self.emit_persisted(
                    run_id,
                    "step_result",
                    json!({
                        "run_id": run_id,
                        "step_id": step_id,
                        "status": "skipped",
                        "summary": "nothing to do",
                        "output_preview": Value::Null,
                        "artifacts": [],
                        "taint_added": [],
                        "duration_ms": 0,
                        "error": Value::Null,
                    }),
                )?;
                self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                continue;
            }

            if !recipe_step.fill.is_empty() {
                let ctx_summary = build_fill_context_summary(&recipe_step, &schema_ctx, &state);
                match fill_args(
                    self.llm.as_ref(),
                    &recipe_step,
                    &schema_ctx,
                    &req.prompt,
                    &ctx_summary,
                    &mut state.model_calls,
                    &mut state.model_used,
                )
                .await
                {
                    Ok(filled) => {
                        if let (Some(base), Some(extra)) =
                            (rendered_args.as_object_mut(), filled.as_object())
                        {
                            for (k, v) in extra {
                                base.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    Err(e) => {
                        if !self
                            .handle_step_error_or_abort(
                                run_id,
                                req,
                                &mut plan,
                                &mut state,
                                step_idx,
                                &recipe_step,
                                &e,
                            )
                            .await?
                        {
                            break;
                        }
                        continue;
                    }
                }
            }

            let call_id = format!("tc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            self.emit_persisted(
                run_id,
                "tool_call",
                json!({
                    "run_id": run_id,
                    "id": call_id,
                    "name": tool_name,
                    "arguments": redact_value(&rendered_args).sanitized,
                    "step_id": step_id,
                }),
            )?;

            let step_timer = Instant::now();

            // `what_changed` searches every available root among downloads, documents, desktop.
            let preview_outcome = if recipe.id == "what_changed" && tool_name == "search_files" {
                self.run_what_changed_search(
                    &rendered_args,
                    &plan.pins,
                    &mut schema_ctx,
                    run_id,
                    &step_id,
                    &req.user_id,
                )
                .await
            } else {
                let mut tool_ctx = ToolRunCtx {
                    host: self.host.as_ref(),
                    roots: &self.roots,
                    store: &self.store,
                    pins: &plan.pins,
                    schema_ctx: &mut schema_ctx,
                    run_id,
                    step_id: &step_id,
                    user_id: &req.user_id,
                };
                preview(&tool_name, rendered_args.clone(), &mut tool_ctx).await
            };

            match preview_outcome {
                Err(e) => {
                    if e.code == "pin_violation" {
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_policy_denied",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "rule": "pin_violation",
                                "detail": e.message,
                            }),
                        )?;
                        plan.steps[step_idx].status = StepStatus::Denied;
                        state.remaining.push(format!("{step_title}: {}", e.message));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "denied",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "denied",
                                "summary": e.message,
                                "output_preview": Value::Null,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": { "code": e.code, "message": e.message },
                            }),
                        )?;
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }
                    if !self
                        .handle_step_error_or_abort(
                            run_id,
                            req,
                            &mut plan,
                            &mut state,
                            step_idx,
                            &recipe_step,
                            &e,
                        )
                        .await?
                    {
                        break;
                    }
                }
                Ok(PreviewOutcome::Result { value, taint_added }) => {
                    state.handles = schema_ctx.handles.clone();
                    state.next_handle = schema_ctx.next_handle;
                    state.taint.extend(taint_added.clone());
                    state
                        .step_outputs
                        .insert(recipe_step.id.clone(), value.clone());
                    plan.steps[step_idx].status = StepStatus::Done;

                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "artifact_ids": [],
                            "taint_added": taint_added,
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": step_title,
                            "output_preview": value,
                            "artifacts": [],
                            "taint_added": taint_added,
                            "duration_ms": step_timer.elapsed().as_millis() as u64,
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                }
                Ok(PreviewOutcome::Approval {
                    preview: preview_val,
                    prepared,
                }) => {
                    if req.mode == RunMode::DryRun
                        && matches!(
                            plan.steps[step_idx].effect,
                            Effect::LocalWrite | Effect::Send
                        )
                    {
                        plan.steps[step_idx].status = StepStatus::SkippedDryRun;
                        state
                            .remaining
                            .push(format!("{step_title}: dry run preview only"));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_result",
                            json!({
                                "step_id": step_id,
                                "tool": tool_name,
                                "status": "skipped_dry_run",
                                "artifact_ids": [],
                                "taint_added": [],
                                "error": Value::Null,
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_result",
                            json!({
                                "run_id": run_id,
                                "step_id": step_id,
                                "status": "skipped_dry_run",
                                "summary": format!("Dry run preview: {step_title}"),
                                "output_preview": preview_val,
                                "artifacts": [],
                                "taint_added": [],
                                "duration_ms": step_timer.elapsed().as_millis() as u64,
                                "error": Value::Null,
                            }),
                        )?;
                        self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                        continue;
                    }

                    let tier = tier_for_recipe_step(
                        plan.steps[step_idx].effect,
                        &tool_name,
                        Some(&recipe.id),
                        &state.taint,
                        true,
                    );
                    let mut exclude_ops: Vec<usize> = Vec::new();

                    if tier != Tier::None
                        && !(tier == Tier::Safe && req.auto_approve == AutoApprove::Safe)
                    {
                        let approval_id = ApprovalId::new().0;
                        let expires_at = (Utc::now()
                            + ChronoDuration::seconds(self.config.approval_timeout_secs as i64))
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        let taint_levels: Vec<&str> = state
                            .taint
                            .iter()
                            .map(|t| match t.level {
                                crate::ring::TaintLevel::Names => "names",
                                crate::ring::TaintLevel::Content => "content",
                            })
                            .collect();
                        let preview_sha256 =
                            hex::encode(Sha256::digest(canonical_json(&preview_val).as_bytes()));

                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_approval_requested",
                            json!({
                                "approval_id": approval_id,
                                "step_id": step_id,
                                "tool": tool_name,
                                "tier": tier,
                                "effect": plan.steps[step_idx].effect,
                                "taint_levels": taint_levels,
                                "preview_sha256": preview_sha256,
                            }),
                        )?;

                        let rx = self
                            .approvals
                            .register_request(ApprovalRequest {
                                id: approval_id.clone(),
                                tool: tool_name.clone(),
                                args: json!({
                                    "ring": true,
                                    "run_id": run_id,
                                    "step_id": step_id,
                                    "tier": tier,
                                    "effect": plan.steps[step_idx].effect,
                                    "taint": state.taint,
                                    "summary": step_title,
                                    "preview": preview_val,
                                }),
                                risk: risk_for_tier(tier).to_owned(),
                            })
                            .map_err(RingError::from)?;

                        plan.steps[step_idx].status = StepStatus::WaitingApproval;
                        state.waiting_step_id = Some(step_id.clone());
                        let plan_json = serde_json::to_string(&plan).map_err(|e| {
                            RingError::internal(format!("failed serializing plan: {e}"))
                        })?;
                        let state_json = serde_json::to_string(&state).map_err(|e| {
                            RingError::internal(format!("failed serializing state: {e}"))
                        })?;
                        self.store.update_run_plan_and_state(
                            run_id,
                            RunStatus::WaitingApproval,
                            Some(&plan_json),
                            &state_json,
                        )?;

                        self.emit_persisted(
                            run_id,
                            "approval_required",
                            json!({
                                "run_id": run_id,
                                "id": approval_id,
                                "step_id": step_id,
                                "tool": tool_name,
                                "args": redact_value(&rendered_args).sanitized,
                                "risk": risk_for_tier(tier),
                                "effect": plan.steps[step_idx].effect,
                                "tier": tier,
                                "summary": step_title,
                                "taint": state.taint,
                                "preview": preview_val,
                                "expires_at": expires_at,
                            }),
                        )?;

                        let outcome = self
                            .approvals
                            .wait_for_decision(
                                &approval_id,
                                rx,
                                Duration::from_secs(self.config.approval_timeout_secs),
                                cancel,
                            )
                            .await;
                        let extras = self.take_decision_extras(&approval_id);
                        exclude_ops = extras.exclude_ops;
                        state.waiting_step_id = None;
                        self.store
                            .update_run_status(run_id, RunStatus::Running, None, None)?;

                        match outcome {
                            ApprovalOutcome::Cancelled => {
                                plan.steps[step_idx].status = StepStatus::Pending;
                                return self
                                    .handle_cancelled(run_id, req, &plan, &state, started_at)
                                    .await;
                            }
                            ApprovalOutcome::Denied | ApprovalOutcome::TimedOut => {
                                let (decision_str, err_code, err_msg) =
                                    if outcome == ApprovalOutcome::TimedOut {
                                        ("timed_out", "approval_timeout", "approval timed out")
                                    } else {
                                        ("denied", "approval_denied", "user denied approval")
                                    };
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_approval_resolved",
                                    json!({
                                        "approval_id": approval_id,
                                        "decision": decision_str,
                                        "by": req.user_id,
                                        "edited": false,
                                        "excluded_ops": [],
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "approval_resolved",
                                    json!({
                                        "run_id": run_id,
                                        "id": approval_id,
                                        "decision": decision_str,
                                        "by": req.user_id,
                                    }),
                                )?;

                                plan.steps[step_idx].status = StepStatus::Denied;
                                state.remaining.push(format!("{step_title}: {err_msg}"));
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": step_id,
                                        "tool": tool_name,
                                        "status": "denied",
                                        "artifact_ids": [],
                                        "taint_added": [],
                                        "error": { "code": err_code, "message": err_msg },
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "status": "denied",
                                        "summary": err_msg,
                                        "output_preview": Value::Null,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": { "code": err_code, "message": err_msg },
                                    }),
                                )?;
                                self.emit_checkpoint(
                                    run_id,
                                    RunStatus::Running,
                                    &plan,
                                    &state,
                                    &step_id,
                                )?;
                                continue;
                            }
                            ApprovalOutcome::Allowed => {
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_approval_resolved",
                                    json!({
                                        "approval_id": approval_id,
                                        "decision": "allowed",
                                        "by": req.user_id,
                                        "edited": extras.edits.is_some(),
                                        "excluded_ops": exclude_ops,
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "approval_resolved",
                                    json!({
                                        "run_id": run_id,
                                        "id": approval_id,
                                        "decision": "allowed",
                                        "by": req.user_id,
                                    }),
                                )?;
                            }
                        }
                    } else if tier == Tier::Safe && req.auto_approve == AutoApprove::Safe {
                        let approval_id = ApprovalId::new().0;
                        self.emit_persisted(
                            run_id,
                            "approval_resolved",
                            json!({
                                "run_id": run_id,
                                "id": approval_id,
                                "decision": "auto_allowed",
                                "by": "policy",
                            }),
                        )?;
                    }

                    // Fail-closed audit intent BEFORE touching disk (W0.5, C10).
                    match prepared.as_ref() {
                        PreparedAction::Batch { batch, label, .. } => {
                            let ops_summary: Vec<Value> = batch
                                .ops
                                .iter()
                                .take(50)
                                .map(|o| {
                                    json!({
                                        "op": o.op.kind(),
                                        "src_vpath": o.op.from_vpath(),
                                        "dst_vpath": o.op.to_vpath(),
                                        "sha256": Value::Null,
                                    })
                                })
                                .collect();
                            let ops_sha256 = hex::encode(Sha256::digest(
                                canonical_json(&Value::Array(ops_summary.clone())).as_bytes(),
                            ));
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_journal_applied",
                                json!({
                                    "phase": "intent",
                                    "journal_id": batch.journal_id,
                                    "step_id": step_id,
                                    "kind": "file_ops",
                                    "label": label,
                                    "op_count": batch.ops.len(),
                                    "failed_count": 0,
                                    "ops_sha256": ops_sha256,
                                    "ops": ops_summary,
                                }),
                            )?;
                        }
                        PreparedAction::Undo { journal_id } => {
                            self.record_audit(
                                run_id,
                                &req.user_id,
                                &req.client,
                                "ring_undo",
                                json!({
                                    "phase": "intent",
                                    "journal_id": journal_id,
                                    "undone": 0,
                                    "failed_count": 0,
                                }),
                            )?;
                        }
                    }

                    let action_label = match prepared.as_ref() {
                        PreparedAction::Batch { label, .. } => label.clone(),
                        PreparedAction::Undo { .. } => "Undo file batch".to_owned(),
                    };
                    let planned_op_count = match prepared.as_ref() {
                        PreparedAction::Batch { batch, .. } => batch.ops.len(),
                        PreparedAction::Undo { .. } => 0,
                    };

                    let mut tool_ctx = ToolRunCtx {
                        host: self.host.as_ref(),
                        roots: &self.roots,
                        store: &self.store,
                        pins: &plan.pins,
                        schema_ctx: &mut schema_ctx,
                        run_id,
                        step_id: &step_id,
                        user_id: &req.user_id,
                    };
                    let applied_val = crate::ring::tools::apply(
                        &tool_name,
                        *prepared,
                        &exclude_ops,
                        &mut tool_ctx,
                    )
                    .await?;

                    state.handles = schema_ctx.handles.clone();
                    state.next_handle = schema_ctx.next_handle;
                    state
                        .step_outputs
                        .insert(recipe_step.id.clone(), applied_val.clone());

                    if tool_name == "undo_last" {
                        let jid = applied_val
                            .get("journal_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let undone = applied_val
                            .get("undone")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let failed_cnt = applied_val
                            .get("failed")
                            .and_then(|v| v.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_undo",
                            json!({
                                "journal_id": jid,
                                "undone": undone,
                                "failed_count": failed_cnt,
                            }),
                        )?;
                    } else if let Some(jid) = applied_val.get("journal_id").and_then(|v| v.as_str())
                    {
                        let failed_cnt = applied_val
                            .get("failed")
                            .and_then(|v| v.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        let ops_summary = if let Ok(Some((_, ops))) = self.store.load_journal(jid) {
                            ops.into_iter()
                                .take(50)
                                .map(|o| {
                                    json!({
                                        "op": o.op,
                                        "src_vpath": o.src_vpath,
                                        "dst_vpath": o.dst_vpath,
                                        "sha256": o.sha256,
                                    })
                                })
                                .collect::<Vec<_>>()
                        } else {
                            Vec::new()
                        };
                        let ops_sha256 = hex::encode(Sha256::digest(
                            canonical_json(&Value::Array(ops_summary.clone())).as_bytes(),
                        ));
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_journal_applied",
                            json!({
                                "journal_id": jid,
                                "step_id": step_id,
                                "kind": "file_ops",
                                "op_count": planned_op_count,
                                "failed_count": failed_cnt,
                                "ops_sha256": ops_sha256,
                                "ops": ops_summary,
                            }),
                        )?;

                        let applied_cnt = applied_val
                            .get("applied")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let dirs_cnt = applied_val
                            .get("dirs_created")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        if applied_cnt > 0 || dirs_cnt > 0 {
                            state.undo_journals.push(jid.to_owned());
                        }
                    }

                    plan.steps[step_idx].status = StepStatus::Done;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_step_result",
                        json!({
                            "step_id": step_id,
                            "tool": tool_name,
                            "status": "done",
                            "artifact_ids": [],
                            "taint_added": [],
                            "error": Value::Null,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "step_result",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "status": "done",
                            "summary": step_title,
                            "output_preview": applied_val,
                            "artifacts": [],
                            "taint_added": [],
                            "duration_ms": step_timer.elapsed().as_millis() as u64,
                            "error": Value::Null,
                        }),
                    )?;

                    if tool_name != "undo_last" {
                        if let Some(jid) = applied_val.get("journal_id").and_then(|v| v.as_str()) {
                            let applied_cnt = applied_val
                                .get("applied")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let dirs_cnt = applied_val
                                .get("dirs_created")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            if applied_cnt > 0 || dirs_cnt > 0 {
                                let expires_at = (Utc::now()
                                    + ChronoDuration::days(self.config.undo_retention_days as i64))
                                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                                self.emit_persisted(
                                    run_id,
                                    "undo_available",
                                    json!({
                                        "run_id": run_id,
                                        "journal_id": jid,
                                        "kind": "file_ops",
                                        "label": action_label,
                                        "op_count": applied_cnt + dirs_cnt,
                                        "expires_at": expires_at,
                                    }),
                                )?;
                            }
                        }
                    }

                    self.emit_checkpoint(run_id, RunStatus::Running, &plan, &state, &step_id)?;
                }
            }
        }

        let any_not_done = plan.steps.iter().any(|s| {
            matches!(
                s.status,
                StepStatus::Failed
                    | StepStatus::Denied
                    | StepStatus::Skipped
                    | StepStatus::SkippedDryRun
            )
        });
        let done_status = if any_not_done {
            DoneStatus::Partial
        } else {
            DoneStatus::Completed
        };

        let summary = if done_status == DoneStatus::Completed {
            if let Some(finish_tmpl) = recipe.finish.as_ref().and_then(|f| f.summary.as_deref()) {
                let slots_map = state.slots.get("a").cloned().unwrap_or_default();
                let tctx = TemplateCtx {
                    slots: &slots_map,
                    slot_defs: &recipe.slots,
                    step_outputs: &state.step_outputs,
                    facts: &state.facts,
                    run_user: &req.user_id,
                    run_date: &today_str,
                };
                render_string(finish_tmpl, &tctx)
                    .unwrap_or_else(|_| format!("Completed {}.", recipe.title))
            } else {
                // Answer-only recipe: prose summary from step outputs.
                let ctx_text = serde_json::to_string_pretty(&state.step_outputs)
                    .unwrap_or_else(|_| "{}".to_owned());
                let (tok_tx, mut tok_rx) = mpsc::unbounded_channel::<String>();
                let text = call_prose(
                    self.llm.as_ref(),
                    &req.prompt,
                    &state.facts,
                    &ctx_text,
                    tok_tx,
                    &mut state.model_calls,
                    &mut state.model_used,
                )
                .await?;
                while let Ok(d) = tok_rx.try_recv() {
                    self.broadcast(
                        run_id,
                        RingEvent {
                            seq: 0,
                            ts: now_utc_rfc3339(),
                            run_id: run_id.to_owned(),
                            event: "token".into(),
                            data: json!({ "run_id": run_id, "delta": d, "step_id": "summary" }),
                        },
                    );
                }
                text
            }
        } else if !state.remaining.is_empty() {
            state.remaining.join("; ")
        } else {
            format!("{} finished partially.", recipe.title)
        };

        self.finish_done(
            run_id,
            req,
            done_status,
            &summary,
            state.remaining.clone(),
            &state,
            started_at,
        )
        .await
    }

    async fn run_what_changed_search(
        &self,
        base_args: &Value,
        pins: &PlanPins,
        schema_ctx: &mut SchemaCtx,
        run_id: &str,
        step_id: &str,
        user_id: &str,
    ) -> RingResult<PreviewOutcome> {
        let mut all_files: Vec<Value> = Vec::new();
        let mut total_scanned = 0u64;
        let mut any_truncated = false;
        let mut all_taint = Vec::new();

        for root_name in ["downloads", "documents", "desktop"] {
            if !self.roots.available_names().iter().any(|n| n == root_name) {
                continue;
            }
            let mut per_args = base_args.clone();
            if let Some(obj) = per_args.as_object_mut() {
                obj.insert("root".into(), Value::String(format!("{root_name}:/")));
            }
            let mut tool_ctx = ToolRunCtx {
                host: self.host.as_ref(),
                roots: &self.roots,
                store: &self.store,
                pins,
                schema_ctx,
                run_id,
                step_id,
                user_id,
            };
            if let PreviewOutcome::Result { value, taint_added } =
                preview("search_files", per_args, &mut tool_ctx).await?
            {
                if let Some(arr) = value.get("files").and_then(|v| v.as_array()) {
                    all_files.extend(arr.clone());
                }
                total_scanned += value.get("scanned").and_then(|v| v.as_u64()).unwrap_or(0);
                any_truncated |= value
                    .get("truncated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                all_taint.extend(taint_added);
            }
        }

        let count = all_files.len();
        Ok(PreviewOutcome::Result {
            value: json!({
                "ok": true,
                "files": all_files,
                "count": count,
                "truncated": any_truncated,
                "scanned": total_scanned,
            }),
            taint_added: all_taint,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_step_error_or_abort(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &mut Plan,
        state: &mut RunState,
        step_idx: usize,
        recipe_step: &crate::ring::recipe::RecipeStepDef,
        err: &RingError,
    ) -> RingResult<bool> {
        let step_id = plan.steps[step_idx].id.clone();
        let tool_name = plan.steps[step_idx].tool.clone();
        let step_title = plan.steps[step_idx].title.clone();
        plan.steps[step_idx].status = StepStatus::Failed;
        state
            .remaining
            .push(format!("{step_title}: {}", err.message));

        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_step_result",
            json!({
                "step_id": step_id,
                "tool": tool_name,
                "status": "failed",
                "artifact_ids": [],
                "taint_added": [],
                "error": { "code": err.code, "message": err.message },
            }),
        )?;
        self.emit_persisted(
            run_id,
            "step_result",
            json!({
                "run_id": run_id,
                "step_id": step_id,
                "status": "failed",
                "summary": err.message,
                "output_preview": Value::Null,
                "artifacts": [],
                "taint_added": [],
                "duration_ms": 0,
                "error": { "code": err.code, "message": err.message },
            }),
        )?;
        self.emit_checkpoint(run_id, RunStatus::Running, plan, state, &step_id)?;
        Ok(recipe_step.on_error == "continue")
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_step_failure(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &mut Plan,
        state: &mut RunState,
        step_idx: usize,
        recipe_step: &crate::ring::recipe::RecipeStepDef,
        err: &RingError,
        started_at: Instant,
    ) -> RingResult<()> {
        let _ = self
            .handle_step_error_or_abort(run_id, req, plan, state, step_idx, recipe_step, err)
            .await?;
        self.finish_done(
            run_id,
            req,
            DoneStatus::Partial,
            &err.message,
            state.remaining.clone(),
            state,
            started_at,
        )
        .await
    }

    async fn handle_cancelled(
        &self,
        run_id: &str,
        req: &StartRun,
        plan: &Plan,
        state: &RunState,
        started_at: Instant,
    ) -> RingResult<()> {
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_run_cancelled",
            json!({}),
        )?;
        let plan_json = serde_json::to_string(plan)
            .map_err(|e| RingError::internal(format!("failed serializing plan: {e}")))?;
        let state_json = serde_json::to_string(state)
            .map_err(|e| RingError::internal(format!("failed serializing state: {e}")))?;
        self.store.update_run_plan_and_state(
            run_id,
            RunStatus::Cancelled,
            Some(&plan_json),
            &state_json,
        )?;
        self.finish_done(
            run_id,
            req,
            DoneStatus::Cancelled,
            "Run cancelled.",
            state.remaining.clone(),
            state,
            started_at,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_done(
        &self,
        run_id: &str,
        req: &StartRun,
        done_status: DoneStatus,
        summary: &str,
        remaining: Vec<String>,
        state: &RunState,
        started_at: Instant,
    ) -> RingResult<()> {
        let run_status = match done_status {
            DoneStatus::Completed => RunStatus::Completed,
            DoneStatus::Partial => RunStatus::Partial,
            DoneStatus::Failed => RunStatus::Failed,
            DoneStatus::Cancelled => RunStatus::Cancelled,
        };
        let duration_ms = started_at.elapsed().as_millis() as u64;
        let audit_seq = self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_run_finished",
            json!({
                "status": done_status,
                "steps_done": state.step_outputs.len(),
                "steps_total": state.step_outputs.len() + remaining.len(),
                "model_used": state.model_used,
                "duration_ms": duration_ms,
            }),
        )?;

        self.store.update_run_status(
            run_id,
            run_status,
            Some(summary),
            Some(&now_utc_rfc3339()),
        )?;

        self.emit_persisted(
            run_id,
            "done",
            json!({
                "run_id": run_id,
                "status": done_status,
                "summary": summary,
                "model_used": state.model_used,
                "audit_seq": audit_seq,
                "remaining": remaining,
                "undo": state.undo_journals,
                "duration_ms": duration_ms,
                "model_calls": state.model_calls,
            }),
        )?;

        Ok(())
    }
}

fn resolve_slot_value(
    sname: &str,
    sdef: &SlotDef,
    model_val: Option<&Value>,
    missing_required_msg: &mut Option<String>,
) -> Value {
    match model_val {
        Some(v) if !v.is_null() => v.clone(),
        _ => {
            if let Some(default_val) = &sdef.default {
                default_val.clone()
            } else {
                if sdef.required && missing_required_msg.is_none() {
                    let desc = if sdef.description.is_empty() {
                        sname
                    } else {
                        &sdef.description
                    };
                    *missing_required_msg = Some(format!("I need to know: {desc}"));
                }
                Value::Null
            }
        }
    }
}

fn render_best_effort_title(
    tmpl: &str,
    slots: &BTreeMap<String, Value>,
    slot_defs: &BTreeMap<String, SlotDef>,
    run_user: &str,
    run_date: &str,
) -> String {
    let empty_outputs = BTreeMap::new();
    let empty_facts = BTreeMap::new();
    let tctx = TemplateCtx {
        slots,
        slot_defs,
        step_outputs: &empty_outputs,
        facts: &empty_facts,
        run_user,
        run_date,
    };
    render_string(tmpl, &tctx).unwrap_or_else(|_| tmpl.to_owned())
}

fn format_file_context_lines(items: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for item in items {
        let h = item.get("h").and_then(|v| v.as_str())?;
        let name = item.get("name").and_then(|v| v.as_str())?;
        let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let date = item
            .get("modified")
            .and_then(|v| v.as_str())
            .and_then(|m| m.get(..10))
            .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-');
        let line = match date {
            Some(d) => format!("  {h}: {name} ({path}) [{d}]\n"),
            None => format!("  {h}: {name} ({path})\n"),
        };
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let mut block = String::new();
    for line in lines {
        if block.chars().count() + line.chars().count() > 8000 {
            break;
        }
        block.push_str(&line);
    }
    Some(block)
}

fn build_fill_context_summary(
    step: &crate::ring::recipe::RecipeStepDef,
    schema_ctx: &SchemaCtx,
    state: &RunState,
) -> String {
    let mut out = String::new();
    for ctx_item in &step.context {
        if let Some((step_id, key)) = ctx_item.split_once('.') {
            if let Some(step_val) = state.step_outputs.get(step_id) {
                if let Some(sub) = step_val.get(key) {
                    if let Some(arr) = sub.as_array() {
                        if let Some(formatted) = format_file_context_lines(arr) {
                            out.push_str(&format!("{ctx_item}:\n{formatted}"));
                            continue;
                        }
                    }
                    let s = serde_json::to_string(sub).unwrap_or_default();
                    let clipped: String = s.chars().take(3000).collect();
                    out.push_str(&format!("{ctx_item}: {clipped}\n"));
                }
            }
        }
    }
    if out.is_empty() && !schema_ctx.handles.is_empty() {
        for (h, rec) in &schema_ctx.handles {
            let line = format!("  {h}: {} ({})\n", rec.name, rec.path);
            if out.chars().count() + line.chars().count() > 8000 {
                break;
            }
            out.push_str(&line);
        }
    }
    out
}

fn risk_for_tier(tier: Tier) -> &'static str {
    match tier {
        Tier::None | Tier::Safe => "low",
        Tier::Confirm => "medium",
        Tier::Strict => "high",
    }
}

fn since_enum_to_date(val: &str) -> Option<String> {
    let days = match val {
        "today" => 0,
        "yesterday" => 1,
        "this_week" => 7,
        "last_week" => 7,
        "this_month" => 30,
        _ => return None,
    };
    let d = Local::now().date_naive() - ChronoDuration::days(days);
    Some(d.format("%Y-%m-%d").to_string())
}
