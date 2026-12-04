use crate::approval::{ApprovalHub, ApprovalOutcome, CancelSignal};
use crate::artifacts::ArtifactRegistry;
use crate::loop_runner::{AgentAuditSink, AgentLlm};
use crate::ring::delegate::{
    budget_exceeded_report, child_tool_catalogue, eligible_delegation_bots,
    extract_facts_from_child_tool_result, match_explicit_delegation, wrap_untrusted_context_value,
    BudgetExceededContext, ChildBudget, CHILD_WALL_CLOCK_SECS, DEFAULT_DELEGATION_MAX_TOKENS,
    DEFAULT_MAX_DELEGATION_DEPTH, MAX_DELEGATIONS_PER_RUN, MIN_CHILD_CALL_BUDGET,
    REPORT_BUDGET_RESERVE,
};

type DelegationFuture<'a> =
    Pin<Box<dyn Future<Output = RingResult<(AgentReport, String)>> + Send + 'a>>;
use crate::ring::extract::DocExtractor;
use crate::ring::fsops::{self, undo_journal, UndoResult};
use crate::ring::llmcalls::{
    call_child_report_with_budget, call_prose, fill_args, fill_args_with_budget, fill_slots,
    plan_child_with_budget,
};
use crate::ring::mail::{
    extract_bare_email_from_header, verify_and_read_attachment_bytes, wrap_evidence,
    MailPolicyConfig, MailReader, MailTransport, OutgoingMail, ALLOWED_ATTACHMENT_EXTENSIONS,
};
use crate::ring::memory::{resolve_contact_words, ContactResolution};
use crate::ring::policy::tier_for_recipe_step;
use crate::ring::recipe::{
    render_args_map, render_string, Recipe, RecipeMatch, RecipeStepDef, SlotDef, TemplateCtx,
};
use crate::ring::roots::RingRoots;
use crate::ring::router::{route, Route};
use crate::ring::store::RingStore;
use crate::ring::tools::{
    find_tool, preview, preview_with_extra, recheck_and_prepare_edited_draft, DocToolCtx,
    MailToolCtx, PreparedAction, PreviewOutcome, SchemaCtx, ToolRunCtx,
};
use crate::ring::types::{
    now_utc_rfc3339, AgentReport, ApprovalId, AutoApprove, DecisionExtras, DelegationId,
    DoneStatus, DraftRow, DraftStatus, Effect, FileRecord, JournalId, JournalKind, JournalRow,
    JournalStatus, Plan, PlanId, PlanPins, PlanSource, PlanStep, RingBotPersona, RingError,
    RingEvent, RingResult, RunId, RunMode, RunRow, RunState, RunStatus, StepStatus, Taint,
    TaintLevel, TaintSource, Tier,
};
use crate::ring::verify::build_run_evidence;
use crate::ring::FileHost;
use crate::tools::ToolDependencies;
use chrono::{Duration as ChronoDuration, Local, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_safety::{canonical_json, redact_value};
use sovereign_types::{ApprovalRequest, SovereignError};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Notify};

#[derive(Debug, Clone)]
pub struct RingRuntimeConfig {
    pub approval_timeout_secs: u64,
    pub undo_retention_days: u32,
    pub max_plan_steps: usize,
    pub max_delegation_depth: usize,
    pub delegation_max_tokens: u32,
    pub delegation_timeout_secs: u64,
    pub default_model_name: String,
}

impl Default for RingRuntimeConfig {
    fn default() -> Self {
        Self {
            approval_timeout_secs: 300,
            undo_retention_days: 14,
            max_plan_steps: 8,
            max_delegation_depth: DEFAULT_MAX_DELEGATION_DEPTH,
            delegation_max_tokens: DEFAULT_DELEGATION_MAX_TOKENS,
            delegation_timeout_secs: CHILD_WALL_CLOCK_SECS,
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

struct QueuedSendHandle {
    run_id: String,
    draft_id: String,
    notify: Arc<Notify>,
    cancelled_reason: Arc<Mutex<Option<String>>>,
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
    pub mail_config: MailPolicyConfig,
    pub mail_transport: Option<Arc<dyn MailTransport>>,
    pub mail_reader: Option<Arc<dyn MailReader>>,
    pub artifacts: Option<Arc<ArtifactRegistry>>,
    pub extractor: Option<Arc<dyn DocExtractor>>,
    pub tool_deps: Option<Arc<ToolDependencies>>,
    pub personas: Vec<RingBotPersona>,
    broadcasters: Mutex<HashMap<String, broadcast::Sender<RingEvent>>>,
    cancel_signals: Mutex<HashMap<String, CancelSignal>>,
    decision_extras: Mutex<HashMap<String, DecisionExtras>>,
    queued_sends: Mutex<HashMap<String, QueuedSendHandle>>,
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
            mail_config: MailPolicyConfig::default(),
            mail_transport: None,
            mail_reader: None,
            artifacts: None,
            extractor: None,
            tool_deps: None,
            personas: Vec::new(),
            broadcasters: Mutex::new(HashMap::new()),
            cancel_signals: Mutex::new(HashMap::new()),
            decision_extras: Mutex::new(HashMap::new()),
            queued_sends: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_mail(
        mut self,
        mail_config: MailPolicyConfig,
        mail_transport: Option<Arc<dyn MailTransport>>,
        mail_reader: Option<Arc<dyn MailReader>>,
    ) -> Self {
        self.mail_config = mail_config;
        self.mail_transport = mail_transport;
        self.mail_reader = mail_reader;
        self
    }

    pub fn with_artifacts(mut self, artifacts: Arc<ArtifactRegistry>) -> Self {
        self.artifacts = Some(artifacts);
        self
    }

    pub fn with_extractor(mut self, extractor: Arc<dyn DocExtractor>) -> Self {
        self.extractor = Some(extractor);
        self
    }

    pub fn with_tool_deps(mut self, tool_deps: Arc<ToolDependencies>) -> Self {
        self.tool_deps = Some(tool_deps);
        self
    }

    pub fn with_personas(mut self, personas: Vec<RingBotPersona>) -> Self {
        self.personas = personas;
        self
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
        let cancelled_drafts = self.store.cancel_queued_drafts_on_startup()?;
        for draft in cancelled_drafts {
            let _ = self.audit.record_event(json!({
                "kind": "ring_mail_cancelled",
                "run_id": draft.run_id,
                "user": draft.user_id,
                "client": "daemon",
                "draft_id": draft.draft_id,
                "reason": "daemon_restart",
            }));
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
            user_attachments: req.attachments.clone(),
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

        self.cancel_queued_sends_for_run(run_id, &run.user_id, &run.client, "run_cancelled")?;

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

    fn cancel_queued_sends_for_run(
        &self,
        run_id: &str,
        user_id: &str,
        client: &str,
        reason: &str,
    ) -> RingResult<()> {
        let queued = self.store.list_queued_drafts_for_run(run_id)?;
        // Fail-closed audit intent before mutating queued_sends or SQLite state.
        for draft in &queued {
            self.record_audit(
                run_id,
                user_id,
                client,
                "ring_mail_cancelled",
                json!({
                    "phase": "intent",
                    "draft_id": draft.draft_id,
                    "reason": reason,
                }),
            )?;
        }
        if let Ok(guard) = self.queued_sends.lock() {
            for handle in guard.values() {
                if handle.run_id == run_id {
                    if let Ok(mut r) = handle.cancelled_reason.lock() {
                        if r.is_none() {
                            *r = Some(reason.to_owned());
                        }
                    }
                    handle.notify.notify_waiters();
                }
            }
        }
        let cancelled = self.store.cancel_queued_drafts_for_run(run_id)?;
        for draft in cancelled {
            self.record_audit(
                run_id,
                user_id,
                client,
                "ring_mail_cancelled",
                json!({
                    "draft_id": draft.draft_id,
                    "reason": reason,
                }),
            )?;
        }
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
        let Some((journal, _)) = self.store.load_journal(journal_id)? else {
            return Err(RingError::not_found(
                "journal_not_found",
                format!("journal '{journal_id}' not found"),
            ));
        };
        if journal.user_id != user_id {
            return Err(RingError::policy_denied("journal belongs to another user"));
        }

        if journal.kind == JournalKind::Email {
            if journal.status != JournalStatus::Applied {
                return Err(RingError::new(
                    "not_undoable",
                    "email send window has already closed",
                ));
            }
            let handle_parts = self.queued_sends.lock().ok().and_then(|g| {
                g.get(journal_id).map(|h| {
                    (
                        h.run_id.clone(),
                        h.draft_id.clone(),
                        Arc::clone(&h.notify),
                        Arc::clone(&h.cancelled_reason),
                    )
                })
            });
            let Some((run_id, draft_id, notify, cancelled_reason)) = handle_parts else {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email send window has already closed",
                ));
            };
            let is_queued = self
                .store
                .get_draft(&draft_id)?
                .is_some_and(|d| d.status == DraftStatus::Queued);
            if !is_queued {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email is already being sent or cancelled",
                ));
            }

            // Fail-closed audit intent before mutating SQLite draft/journal state.
            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_undo",
                json!({
                    "phase": "intent",
                    "journal_id": journal_id,
                    "draft_id": &draft_id,
                }),
            )?;

            if let Ok(mut r) = cancelled_reason.lock() {
                if r.is_none() {
                    *r = Some("user_undo".to_owned());
                }
            }
            let transitioned = self.store.transition_queued_draft_to_cancelled(&draft_id)?;
            if !transitioned {
                let _ =
                    self.store
                        .finalize_journal_status(journal_id, JournalStatus::Expired, None);
                return Err(RingError::new(
                    "not_undoable",
                    "email is already being sent or cancelled",
                ));
            }

            let now = now_utc_rfc3339();
            self.store
                .finalize_journal_status(journal_id, JournalStatus::Undone, Some(&now))?;
            notify.notify_waiters();

            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_mail_cancelled",
                json!({
                    "draft_id": draft_id,
                    "reason": "user_undo",
                }),
            )?;
            self.record_audit(
                &run_id,
                user_id,
                "api",
                "ring_undo",
                json!({
                    "journal_id": journal_id,
                    "undone": 1,
                    "failed_count": 0,
                }),
            )?;

            return Ok(UndoResult {
                journal_id: journal_id.to_owned(),
                status: JournalStatus::Undone,
                undone: 1,
                failed: Vec::new(),
            });
        }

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
                user_attachments: req.attachments.clone(),
                ..RunState::default()
            };

            let mut routed_kind = "recipe";
            let mut routed_recipes: Vec<String> = Vec::new();
            let selected_recipe: Recipe;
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
                    if let Some((bot_id, task)) =
                        match_explicit_delegation(&req.prompt, &self.personas)
                    {
                        let mut args_map = BTreeMap::new();
                        args_map.insert("bot_id".to_owned(), json!(bot_id));
                        args_map.insert("task".to_owned(), json!(task));
                        args_map.insert("inputs".to_owned(), json!([]));
                        let step_title = format!(
                            "Ask {bot_id}: {}",
                            task.chars().take(48).collect::<String>()
                        );
                        routed_kind = "planner";
                        routed_recipes.push("ask_agent".to_owned());
                        selected_recipe = Recipe {
                            id: "delegate_direct".to_owned(),
                            title: format!("Ask {bot_id}"),
                            description: "Delegate a bounded task to a specialist bot.".to_owned(),
                            family: "agents".to_owned(),
                            priority: 50,
                            matcher: RecipeMatch {
                                any: vec![".*".to_owned()],
                                all: Vec::new(),
                                none: Vec::new(),
                                examples: Vec::new(),
                                verbs: Vec::new(),
                            },
                            slots: BTreeMap::new(),
                            steps: vec![RecipeStepDef {
                                id: "ask".to_owned(),
                                tool: "ask_agent".to_owned(),
                                title: step_title,
                                args: args_map,
                                fill: Vec::new(),
                                hint: None,
                                context: Vec::new(),
                                agent: Some("lead".to_owned()),
                                on_error: "abort".to_owned(),
                                effect: Some(Effect::Meta),
                            }],
                            finish: None,
                            valid: true,
                            compiled_any: Vec::new(),
                            compiled_all: Vec::new(),
                            compiled_none: Vec::new(),
                        };
                    } else {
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
                }
                Route::Recipe(recipe_id) => {
                    selected_recipe = self
                        .recipes
                        .iter()
                        .find(|r| r.id == recipe_id)
                        .cloned()
                        .ok_or_else(|| RingError::internal("routed recipe vanished"))?;
                    routed_recipes.push(selected_recipe.id.clone());
                }
            }

            recipe = selected_recipe;
            self.store
                .update_run_route(run_id, routed_kind, Some(&recipe.id))?;
            self.record_audit(
                run_id,
                &req.user_id,
                &req.client,
                "ring_route",
                json!({ "route": routed_kind, "recipes": &routed_recipes }),
            )?;
            self.emit_persisted(
                run_id,
                "route",
                json!({
                    "run_id": run_id,
                    "kind": routed_kind,
                    "recipes": &routed_recipes,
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
                    let resolved = resolve_contact_slot_if_needed(
                        &self.store,
                        &req.user_id,
                        sdef,
                        val,
                        true,
                        &mut missing_required_msg,
                    )?;
                    slot_values.insert(sname.clone(), resolved);
                }
            }

            let mut pins = PlanPins::default();
            for (sname, sdef) in &recipe.slots {
                if let Some(pin_kind) = sdef.pin.as_deref() {
                    match (pin_kind, slot_values.get(sname)) {
                        ("source_root", Some(Value::String(s))) => pins.source_root.push(s.clone()),
                        ("dest_root", Some(Value::String(s))) => pins.dest_root.push(s.clone()),
                        ("recipient", Some(Value::String(s))) => pins.recipients.push(s.clone()),
                        ("recipient", Some(Value::Array(arr))) => {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    pins.recipients.push(s.to_owned());
                                }
                            }
                        }
                        _ => {}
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
                let tier =
                    tier_for_recipe_step(effect, &rstep.tool, Some(&recipe.id), &state.taint, true);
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
        let latest_email = recipe.id == "email_summarize" && is_latest_request(&req.prompt);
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
                    let val = if latest_email && sname == "query" {
                        Value::String(String::new())
                    } else {
                        resolve_slot_value(
                            sname,
                            sdef,
                            other_raw.get(sname),
                            &mut missing_required_msg,
                        )
                    };
                    let resolved = resolve_contact_slot_if_needed(
                        &self.store,
                        &req.user_id,
                        sdef,
                        val,
                        recipe.id != "email_summarize" || sname != "sender",
                        &mut missing_required_msg,
                    )?;
                    entry.insert(sname.clone(), resolved);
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
        if latest_email {
            state
                .slots
                .entry("a".into())
                .or_default()
                .insert("query".into(), Value::String(String::new()));
        }

        let mut schema_ctx = SchemaCtx {
            handles: state.handles.clone(),
            next_handle: state.next_handle,
            from_model_fill: false,
            messages: state.messages.clone(),
            next_msg_handle: state.next_msg_handle,
            contacts: state.contacts.clone(),
            next_contact_handle: state.next_contact_handle,
            drafts: Vec::new(),
            allowed_bots: eligible_delegation_bots(&self.personas),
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

            let step_agent = plan.steps[step_idx].agent.clone();
            let frame_delegation = if step_agent != "lead" && tool_name != "ask_agent" {
                let dlg_id = DelegationId::new().0;
                self.emit_persisted(
                    run_id,
                    "delegation",
                    json!({
                        "run_id": run_id,
                        "delegation_id": dlg_id,
                        "parent_step_id": step_id,
                        "agent_path": [step_agent.clone()],
                        "bot_id": step_agent,
                        "task": step_title,
                        "status": "started",
                        "depth": 1,
                        "tokens_used": 0,
                        "report": Value::Null,
                    }),
                )?;
                Some(dlg_id)
            } else {
                None
            };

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
            let evidence = build_run_evidence(&req.prompt, &state.facts, &state.step_outputs);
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
            } else if tool_name == "ask_agent" {
                self.execute_ask_agent_tool(
                    run_id,
                    req,
                    &step_id,
                    &rendered_args,
                    &[],
                    1,
                    &mut state,
                    &plan.pins,
                    &mut schema_ctx,
                    cancel,
                )
                .await
            } else {
                // In email_reply, pin From from the selected search.messages record BEFORE reading body.
                let mut pre_read_err: Option<RingError> = None;
                if recipe.id == "email_reply" && tool_name == "email_read" {
                    let msg_h = rendered_args
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if let Some(rec) = schema_ctx.messages.get(msg_h) {
                        match extract_bare_email_from_header(&rec.from) {
                            Ok(bare) => {
                                if !plan
                                    .pins
                                    .recipients
                                    .iter()
                                    .any(|r| r.eq_ignore_ascii_case(&bare))
                                {
                                    plan.pins.recipients.push(bare);
                                }
                            }
                            Err(e) => {
                                pre_read_err = Some(RingError::pin_violation(format!(
                                    "selected message '{msg_h}' has invalid From address: {}",
                                    e.message
                                )));
                            }
                        }
                    }
                }
                if let Some(err) = pre_read_err {
                    Err(err)
                } else {
                    let mail_ctx = MailToolCtx {
                        mail_config: &self.mail_config,
                        mail_transport: self.mail_transport.as_deref(),
                        mail_reader: self.mail_reader.as_deref(),
                        artifacts: self.artifacts.as_deref(),
                        run_artifacts: &state.run_artifacts,
                        user_attachments: &state.user_attachments,
                        evidence: &evidence,
                        facts: &state.facts,
                    };
                    let doc_ctx = DocToolCtx {
                        extractor: self.extractor.as_deref(),
                        tool_deps: self.tool_deps.as_deref(),
                        allow_vision: step_agent == "inspector",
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
                    let res = preview_with_extra(
                        &tool_name,
                        rendered_args.clone(),
                        &mut tool_ctx,
                        Some(&mail_ctx),
                        Some(&doc_ctx),
                    )
                    .await;
                    match res {
                        Ok(PreviewOutcome::Result {
                            ref value,
                            taint_added: _,
                        }) if recipe.id == "email_reply" && tool_name == "email_read" => {
                            let read_from = value
                                .get("from")
                                .and_then(|v| v.as_str())
                                .and_then(|s| extract_bare_email_from_header(s).ok());
                            let matches_pin = read_from.as_ref().is_some_and(|bare| {
                                plan.pins
                                    .recipients
                                    .iter()
                                    .any(|r| r.eq_ignore_ascii_case(bare))
                            });
                            if matches_pin {
                                res
                            } else {
                                Err(RingError::pin_violation(
                                    "email_read sender does not match pinned From in search.messages",
                                ))
                            }
                        }
                        other => other,
                    }
                }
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
                    state.messages = schema_ctx.messages.clone();
                    state.next_msg_handle = schema_ctx.next_msg_handle;
                    state.contacts = schema_ctx.contacts.clone();
                    state.next_contact_handle = schema_ctx.next_contact_handle;
                    state.taint.extend(taint_added.clone());
                    state
                        .step_outputs
                        .insert(recipe_step.id.clone(), value.clone());

                    if tool_name == "email_draft" {
                        if let Some(verif) = value.get("verifier") {
                            let ok = verif.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                            let unsupported = verif
                                .get("unsupported")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            self.emit_persisted(
                                run_id,
                                "verifier",
                                json!({
                                    "run_id": run_id,
                                    "step_id": step_id,
                                    "ok": ok,
                                    "unsupported": unsupported,
                                }),
                            )?;
                        }
                    } else if tool_name == "notify_user" {
                        self.emit_persisted(
                            run_id,
                            "notify",
                            json!({
                                "run_id": run_id,
                                "title": value.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                                "body": value.get("body").and_then(|v| v.as_str()).unwrap_or(""),
                                "level": value.get("level").and_then(|v| v.as_str()).unwrap_or("info"),
                            }),
                        )?;
                    }

                    let mut step_artifact_ids: Vec<String> = Vec::new();
                    if let Some(created) = value.get("created_artifacts").and_then(|v| v.as_array())
                    {
                        for art in created {
                            if let Some(id) = art.get("id").and_then(|v| v.as_str()) {
                                step_artifact_ids.push(id.to_owned());
                                if !state.run_artifacts.iter().any(|existing| existing == id) {
                                    state.run_artifacts.push(id.to_owned());
                                }
                                self.emit_persisted(
                                    run_id,
                                    "artifact",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "id": id,
                                        "kind": art.get("kind").cloned().unwrap_or(Value::Null),
                                        "path": art.get("path").cloned().unwrap_or(Value::Null),
                                        "sha256": art.get("sha256").cloned().unwrap_or(Value::Null),
                                    }),
                                )?;
                            }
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
                            "artifact_ids": step_artifact_ids,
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
                            "artifacts": step_artifact_ids,
                            "taint_added": taint_added,
                            "duration_ms": step_timer.elapsed().as_millis() as u64,
                            "error": Value::Null,
                        }),
                    )?;
                    if let Some(ref dlg_id) = frame_delegation {
                        let report = AgentReport {
                            ok: true,
                            summary: step_title.clone(),
                            findings: Vec::new(),
                            tables: Vec::new(),
                            artifacts: step_artifact_ids.clone(),
                            remaining: Vec::new(),
                            facts: BTreeMap::new(),
                            error: None,
                        };
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_delegation",
                            json!({
                                "delegation_id": dlg_id,
                                "bot_id": step_agent,
                                "depth": 1,
                                "status": "finished",
                                "tokens_used": 0,
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "delegation",
                            json!({
                                "run_id": run_id,
                                "delegation_id": dlg_id,
                                "parent_step_id": step_id,
                                "agent_path": [step_agent],
                                "bot_id": step_agent,
                                "task": step_title,
                                "status": "finished",
                                "depth": 1,
                                "tokens_used": 0,
                                "report": report,
                            }),
                        )?;
                    }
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
                    let mut email_edits: Option<crate::ring::types::EmailEdits> = None;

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
                        let was_edited = extras.edits.is_some();
                        email_edits = extras.edits;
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
                                        "edited": was_edited,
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

                    if let PreparedAction::EmailSend { draft_id } = *prepared {
                        match self
                            .execute_email_send_with_delay(
                                run_id,
                                req,
                                &step_id,
                                &draft_id,
                                email_edits.as_ref(),
                                &state.facts,
                                &evidence,
                                cancel,
                            )
                            .await
                        {
                            Ok(EmailSendOutcome::Sent(applied_val)) => {
                                state
                                    .step_outputs
                                    .insert(recipe_step.id.clone(), applied_val.clone());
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
                                self.emit_checkpoint(
                                    run_id,
                                    RunStatus::Running,
                                    &plan,
                                    &state,
                                    &step_id,
                                )?;
                                continue;
                            }
                            Ok(EmailSendOutcome::UserUndone) => {
                                plan.steps[step_idx].status = StepStatus::Denied;
                                state.remaining.push(format!(
                                    "{step_title}: send cancelled inside undo window"
                                ));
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
                                        "error": { "code": "user_undo", "message": "send cancelled inside undo window" },
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": step_id,
                                        "status": "denied",
                                        "summary": "send cancelled inside undo window",
                                        "output_preview": Value::Null,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": { "code": "user_undo", "message": "send cancelled inside undo window" },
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
                            Ok(EmailSendOutcome::RunCancelled) => {
                                plan.steps[step_idx].status = StepStatus::Pending;
                                return self
                                    .handle_cancelled(run_id, req, &plan, &state, started_at)
                                    .await;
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
                        PreparedAction::EmailSend { .. } => unreachable!("handled above"),
                    }

                    let action_label = match prepared.as_ref() {
                        PreparedAction::Batch { label, .. } => label.clone(),
                        PreparedAction::Undo { .. } => "Undo file batch".to_owned(),
                        PreparedAction::EmailSend { .. } => unreachable!("handled above"),
                    };
                    let planned_op_count = match prepared.as_ref() {
                        PreparedAction::Batch { batch, .. } => batch.ops.len(),
                        PreparedAction::Undo { .. } => 0,
                        PreparedAction::EmailSend { .. } => 0,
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
                // Answer-only recipe: prose summary from step outputs (email/delegation fields evidence-wrapped).
                let wrapped_outputs = serde_json::to_value(&state.step_outputs)
                    .map(|v| wrap_untrusted_context_value(&v))
                    .unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
                let ctx_text = serde_json::to_string_pretty(&wrapped_outputs)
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

        if done_status == DoneStatus::Completed
            && recipe.finish.as_ref().and_then(|f| f.learn.as_deref()) == Some("contact_used")
        {
            for addr in &plan.pins.recipients {
                let _ = self.store.bump_contact_use_count(&req.user_id, addr);
            }
        }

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
        self.cancel_queued_sends_for_run(run_id, &req.user_id, &req.client, "run_cancelled")?;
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
    async fn execute_email_send_with_delay(
        &self,
        run_id: &str,
        req: &StartRun,
        step_id: &str,
        draft_id: &str,
        edits: Option<&crate::ring::types::EmailEdits>,
        facts: &BTreeMap<String, String>,
        evidence: &str,
        cancel: &CancelSignal,
    ) -> RingResult<EmailSendOutcome> {
        let transport = self
            .mail_transport
            .as_deref()
            .ok_or_else(|| RingError::new("mail_unavailable", "mail transport is unavailable"))?;

        let mut draft = self
            .store
            .get_draft(draft_id)?
            .ok_or_else(|| RingError::invalid_input(format!("unknown draft '{draft_id}'")))?;

        if let Some(ed) = edits {
            match recheck_and_prepare_edited_draft(&draft, ed, facts, evidence) {
                Ok((new_subj, new_body, verifier, recheck)) => {
                    self.emit_persisted(
                        run_id,
                        "verifier",
                        json!({
                            "run_id": run_id,
                            "step_id": step_id,
                            "ok": verifier.ok,
                            "unsupported": verifier.unsupported,
                        }),
                    )?;
                    if !recheck.ok {
                        self.store.update_draft_content_and_status(
                            draft_id,
                            &new_subj,
                            &new_body,
                            DraftStatus::Blocked,
                        )?;
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_policy_denied",
                            json!({
                                "step_id": step_id,
                                "tool": "email_send",
                                "rule": "edited_mail_blocked",
                                "detail": recheck.violations.join(", "),
                            }),
                        )?;
                        return Err(RingError::new(
                            "mail_policy",
                            format!("edited email blocked: {}", recheck.violations.join(", ")),
                        ));
                    }
                    self.store.update_draft_content_and_status(
                        draft_id,
                        &new_subj,
                        &new_body,
                        DraftStatus::Draft,
                    )?;
                    draft.subject = new_subj;
                    draft.body = new_body;
                }
                Err(e) => {
                    self.store.update_draft_content_and_status(
                        draft_id,
                        &draft.subject,
                        &draft.body,
                        DraftStatus::Blocked,
                    )?;
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_policy_denied",
                        json!({
                            "step_id": step_id,
                            "tool": "email_send",
                            "rule": "edited_mail_blocked",
                            "detail": e.message,
                        }),
                    )?;
                    return Err(RingError::new("mail_policy", e.message));
                }
            }
        }

        let delay_secs = self.mail_config.send_delay_secs;
        let send_after = (Utc::now() + ChronoDuration::seconds(delay_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let journal_id = JournalId::new().0;
        let label = format!("Send email: {}", draft.subject);
        let created_at = now_utc_rfc3339();
        let body_sha256 = hex::encode(Sha256::digest(draft.body.as_bytes()));
        let att_audit: Vec<Value> = draft
            .attachments
            .iter()
            .map(|a| json!({ "name": a.name, "size": a.size, "sha256": a.sha256 }))
            .collect();

        // Fail-closed audit before queuing (SECURITY S4 #13).
        self.record_audit(
            run_id,
            &req.user_id,
            &req.client,
            "ring_mail_queued",
            json!({
                "draft_id": draft_id,
                "to": draft.to,
                "cc": draft.cc,
                "subject": draft.subject,
                "body_sha256": body_sha256,
                "attachments": att_audit,
                "send_after": send_after,
            }),
        )?;

        self.store.insert_pending_journal(
            &JournalRow {
                journal_id: journal_id.clone(),
                run_id: run_id.to_owned(),
                step_id: step_id.to_owned(),
                user_id: req.user_id.to_owned(),
                kind: JournalKind::Email,
                label: label.clone(),
                status: JournalStatus::Applied,
                created_at,
                undone_at: None,
            },
            &[],
        )?;
        self.store.mark_draft_queued(draft_id, &send_after)?;

        let notify = Arc::new(Notify::new());
        let cancelled_reason = Arc::new(Mutex::new(None));
        if let Ok(mut guard) = self.queued_sends.lock() {
            guard.insert(
                journal_id.clone(),
                QueuedSendHandle {
                    run_id: run_id.to_owned(),
                    draft_id: draft_id.to_owned(),
                    notify: Arc::clone(&notify),
                    cancelled_reason: Arc::clone(&cancelled_reason),
                },
            );
        }

        self.emit_persisted(
            run_id,
            "undo_available",
            json!({
                "run_id": run_id,
                "journal_id": journal_id,
                "kind": "email",
                "label": label,
                "op_count": 1,
                "expires_at": send_after,
            }),
        )?;

        if delay_secs > 0 && !cancel.is_cancelled() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
                _ = notify.notified() => {}
                _ = cancel.wait_cancelled() => {}
            }
        }

        if let Ok(mut guard) = self.queued_sends.lock() {
            guard.remove(&journal_id);
        }

        let reason = cancelled_reason.lock().ok().and_then(|g| g.clone());
        if reason.as_deref() == Some("user_undo") {
            return Ok(EmailSendOutcome::UserUndone);
        }
        if reason.as_deref() == Some("run_cancelled") || cancel.is_cancelled() {
            self.cancel_queued_sends_for_run(run_id, &req.user_id, &req.client, "run_cancelled")?;
            return Ok(EmailSendOutcome::RunCancelled);
        }

        // Re-check DB status atomically in case undo/cancel raced right as timer fired.
        if let Some(fresh) = self.store.get_draft(draft_id)? {
            if fresh.status == DraftStatus::Cancelled {
                return Ok(EmailSendOutcome::UserUndone);
            }
        }

        let outgoing = OutgoingMail {
            from: self.mail_config.from_address.clone(),
            to: draft.to.clone(),
            cc: draft.cc.clone(),
            subject: draft.subject.clone(),
            body: draft.body.clone(),
            attachments: draft.attachments.clone(),
            in_reply_to: draft.in_reply_to.clone(),
        };

        let send_res = match self.verify_draft_attachments_before_send(&draft) {
            Ok(()) => transport.send(&outgoing).await,
            Err(e) => Err(e),
        };

        match send_res {
            Ok(message_id) => {
                let sent_at = now_utc_rfc3339();
                self.store
                    .mark_draft_sent(draft_id, &sent_at, &message_id)?;
                self.store
                    .finalize_journal_status(&journal_id, JournalStatus::Expired, None)?;
                self.record_audit(
                    run_id,
                    &req.user_id,
                    &req.client,
                    "ring_mail_sent",
                    json!({
                        "draft_id": draft_id,
                        "message_id": message_id,
                        "smtp_host": transport.smtp_host(),
                    }),
                )?;
                Ok(EmailSendOutcome::Sent(json!({
                    "ok": true,
                    "draft": draft_id,
                    "status": "sent",
                    "message_id": message_id,
                    "to": draft.to,
                })))
            }
            Err(e) => {
                let _ = self.store.mark_draft_failed(draft_id);
                let _ =
                    self.store
                        .finalize_journal_status(&journal_id, JournalStatus::Expired, None);
                let code = if e.code == "mail_policy" || e.code == "mail_unavailable" {
                    e.code
                } else {
                    "mail_send_failed"
                };
                Err(RingError::new(code, e.message))
            }
        }
    }

    fn verify_draft_attachments_before_send(&self, draft: &DraftRow) -> RingResult<()> {
        for att in &draft.attachments {
            let ext = Path::new(&att.name)
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !ALLOWED_ATTACHMENT_EXTENSIONS.contains(&ext.as_str()) {
                return Err(RingError::new(
                    "mail_policy",
                    format!("attachment '{}' has disallowed extension", att.name),
                ));
            }
            if let Some(art_id) = att.source.strip_prefix("artifact:/") {
                let registry = self.artifacts.as_deref().ok_or_else(|| {
                    RingError::new(
                        "mail_send_failed",
                        "artifact registry unavailable for attachment verification",
                    )
                })?;
                let loaded = registry
                    .get_bytes(art_id)
                    .map_err(|e| match e {
                        SovereignError::PolicyDenied(msg) => RingError::new("mail_policy", msg),
                        other => RingError::new("mail_send_failed", other.to_string()),
                    })?
                    .ok_or_else(|| {
                        RingError::new(
                            "mail_policy",
                            format!("artifact attachment '{}' is no longer active", att.name),
                        )
                    })?;
                let rel = loaded
                    .metadata
                    .path
                    .strip_prefix("artifacts/")
                    .unwrap_or(loaded.metadata.path.as_str());
                let expected_path = registry.artifacts_dir().join(rel);
                if Path::new(&att.abs_path) != expected_path {
                    return Err(RingError::new(
                        "mail_policy",
                        format!(
                            "attachment '{}' path escaped artifact confinement",
                            att.name
                        ),
                    ));
                }
                let bytes = verify_and_read_attachment_bytes(att)?;
                if bytes.len() != loaded.bytes.len() || bytes != loaded.bytes {
                    return Err(RingError::new(
                        "mail_policy",
                        format!("artifact attachment '{}' content mismatch", att.name),
                    ));
                }
            } else {
                let vp = self
                    .roots
                    .parse(&att.source)
                    .map_err(|e| RingError::new("mail_policy", e.message))?;
                let resolved = self.roots.resolve_read(&vp).map_err(|e| {
                    if e.code == "not_found" {
                        RingError::new("mail_send_failed", e.message)
                    } else {
                        RingError::new("mail_policy", e.message)
                    }
                })?;
                if resolved != Path::new(&att.abs_path) {
                    return Err(RingError::new(
                        "mail_policy",
                        format!("attachment '{}' path mismatch", att.name),
                    ));
                }
                let _ = verify_and_read_attachment_bytes(att)?;
            }
        }
        Ok(())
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

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_ask_agent_tool(
        &self,
        run_id: &str,
        req: &StartRun,
        parent_step_id: &str,
        args: &Value,
        parent_agent_path: &[String],
        depth: usize,
        parent_state: &mut RunState,
        parent_pins: &PlanPins,
        parent_schema_ctx: &mut SchemaCtx,
        cancel: &CancelSignal,
    ) -> RingResult<PreviewOutcome> {
        let bot_id = args
            .get("bot_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RingError::invalid_input("ask_agent requires 'bot_id'"))?;
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RingError::invalid_input("ask_agent requires non-empty 'task'"))?;
        let inputs: Vec<String> = args
            .get("inputs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        let (report, delegation_id) = self
            .run_delegated_child(
                run_id,
                req,
                parent_step_id,
                bot_id,
                task,
                &inputs,
                parent_agent_path,
                depth,
                parent_state,
                parent_pins,
                parent_schema_ctx,
                cancel,
            )
            .await?;

        for (k, v) in &report.facts {
            parent_state.facts.insert(k.clone(), v.clone());
        }
        let report_val = serde_json::to_value(&report)
            .map_err(|e| RingError::internal(format!("serialize agent report: {e}")))?;

        Ok(PreviewOutcome::Result {
            value: report_val,
            taint_added: vec![Taint {
                level: TaintLevel::Content,
                source: TaintSource::Agent,
                source_ref: format!("{bot_id}:{delegation_id}"),
                step_id: parent_step_id.to_owned(),
            }],
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_delegated_child<'a>(
        &'a self,
        run_id: &'a str,
        req: &'a StartRun,
        parent_step_id: &'a str,
        bot_id: &'a str,
        task: &'a str,
        inputs: &'a [String],
        parent_agent_path: &'a [String],
        depth: usize,
        parent_state: &'a mut RunState,
        parent_pins: &'a PlanPins,
        parent_schema_ctx: &'a mut SchemaCtx,
        cancel: &'a CancelSignal,
    ) -> DelegationFuture<'a> {
        Box::pin(async move {
            if depth > self.config.max_delegation_depth {
                return Err(RingError::new(
                    "delegation_depth",
                    format!(
                        "delegation depth {depth} exceeds max {}",
                        self.config.max_delegation_depth
                    ),
                ));
            }
            if parent_state.delegations_count >= MAX_DELEGATIONS_PER_RUN {
                return Err(RingError::policy_denied(format!(
                    "maximum of {MAX_DELEGATIONS_PER_RUN} ask_agent calls per run reached"
                )));
            }
            let persona = self
                .personas
                .iter()
                .find(|p| p.id == bot_id && p.id != "lead" && !p.ring_tools.is_empty())
                .cloned()
                .ok_or_else(|| {
                    RingError::new(
                        "unknown_bot",
                        format!("bot '{bot_id}' is not configured for delegation"),
                    )
                })?;

            parent_state.delegations_count += 1;
            let delegation_id = DelegationId::new().0;
            let mut child_agent_path = parent_agent_path.to_vec();
            child_agent_path.push(bot_id.to_owned());

            self.emit_persisted(
                run_id,
                "delegation",
                json!({
                    "run_id": run_id,
                    "delegation_id": delegation_id,
                    "parent_step_id": parent_step_id,
                    "agent_path": child_agent_path,
                    "bot_id": bot_id,
                    "task": task,
                    "status": "started",
                    "depth": depth,
                    "tokens_used": 0,
                    "report": Value::Null,
                }),
            )?;

            let catalogue = child_tool_catalogue(&persona, depth, self.config.max_delegation_depth);
            let mut child_schema_ctx = SchemaCtx {
                handles: BTreeMap::new(),
                next_handle: parent_schema_ctx.next_handle,
                from_model_fill: false,
                messages: BTreeMap::new(),
                next_msg_handle: 1,
                contacts: BTreeMap::new(),
                next_contact_handle: 1,
                drafts: Vec::new(),
                allowed_bots: eligible_delegation_bots(&self.personas),
            };
            if inputs.is_empty() {
                child_schema_ctx.handles = parent_schema_ctx.handles.clone();
            } else {
                for inp in inputs {
                    if let Some(rec) = parent_schema_ctx.handles.get(inp) {
                        child_schema_ctx.handles.insert(inp.clone(), rec.clone());
                    } else if let Ok(vp) = self.roots.parse(inp) {
                        if let Ok(Some(meta)) = self.host.stat(&vp).await {
                            let h = format!("f{}", child_schema_ctx.next_handle);
                            child_schema_ctx.next_handle += 1;
                            child_schema_ctx.handles.insert(
                                h.clone(),
                                FileRecord {
                                    h,
                                    path: meta.path,
                                    name: meta.name,
                                    ext: meta.ext,
                                    size: meta.size,
                                    modified: meta.modified,
                                    is_dir: meta.is_dir,
                                },
                            );
                        }
                    }
                }
            }

            let mut inputs_summary = String::new();
            for (h, rec) in &child_schema_ctx.handles {
                inputs_summary.push_str(&format!("  {h}: {} ({})\n", rec.name, rec.path));
            }
            if inputs_summary.is_empty() && !inputs.is_empty() {
                inputs_summary = format!("inputs: {}", inputs.join(", "));
            }

            let budget = self.config.delegation_max_tokens;
            let child_budget = ChildBudget::new(budget);
            let wall_clock = Duration::from_secs(self.config.delegation_timeout_secs.max(1));

            let exec_res = tokio::time::timeout(wall_clock, async {
                let mut child_remaining: Vec<String> = Vec::new();
                let mut budget_hit = false;
                let plan_entries = match plan_child_with_budget(
                    self.llm.as_ref(),
                    &persona,
                    task,
                    &inputs_summary,
                    &catalogue,
                    &mut parent_state.model_calls,
                    &mut parent_state.model_used,
                    Some((&child_budget, REPORT_BUDGET_RESERVE)),
                )
                .await
                {
                    Ok((entries, _)) => entries,
                    Err(e) if e.code == "delegation_budget" => {
                        budget_hit = true;
                        Vec::new()
                    }
                    Err(e) => return Err(e),
                };

                let mut done_summaries: Vec<String> = Vec::new();
                let mut step_outputs_summary = String::new();
                let mut child_findings = Vec::new();
                let mut child_artifacts: Vec<String> = Vec::new();
                let child_tables: Vec<String> = Vec::new();
                let mut child_facts: BTreeMap<String, String> = BTreeMap::new();
                let mut child_taint: Vec<Taint> = parent_state.taint.clone();
                if child_budget.spent() >= budget {
                    budget_hit = true;
                }

                if !budget_hit {
                    for (idx, entry) in plan_entries.iter().enumerate() {
                        if cancel.is_cancelled() {
                            return Err(RingError::new(
                                "cancelled",
                                "run cancelled during delegation",
                            ));
                        }
                        if entry.use_tool == "cannot_do" {
                            if !entry.intent.trim().is_empty() {
                                child_remaining.push(entry.intent.clone());
                            }
                            continue;
                        }
                        if child_budget.remaining()
                            < REPORT_BUDGET_RESERVE.saturating_add(MIN_CHILD_CALL_BUDGET)
                        {
                            child_remaining.push(format!(
                                "{}: stopped before call (token budget)",
                                entry.intent
                            ));
                            budget_hit = true;
                            break;
                        }

                        let Some(spec) = find_tool(&entry.use_tool) else {
                            return Err(RingError::policy_denied(format!(
                                "child attempted unknown tool '{}'",
                                entry.use_tool
                            )));
                        };
                        let allowed_child_tool = matches!(
                            spec.effect,
                            Effect::Read | Effect::Artifact
                        ) || (entry.use_tool == "ask_agent"
                            && depth < self.config.max_delegation_depth);
                        if !allowed_child_tool {
                            return Err(RingError::policy_denied(format!(
                                "tool '{}' with effect '{:?}' is forbidden in child runs",
                                entry.use_tool, spec.effect
                            )));
                        }

                        let c_step_id = format!("{delegation_id}.s{}", idx + 1);
                        self.record_audit(
                            run_id,
                            &req.user_id,
                            &req.client,
                            "ring_step_started",
                            json!({
                                "step_id": c_step_id,
                                "tool": entry.use_tool,
                                "agent_path": child_agent_path,
                                "args": { "intent": entry.intent },
                            }),
                        )?;
                        self.emit_persisted(
                            run_id,
                            "step_started",
                            json!({
                                "run_id": run_id,
                                "step_id": c_step_id,
                                "tool": entry.use_tool,
                                "title": entry.intent,
                                "agent_path": child_agent_path,
                                "attempt": 1,
                            }),
                        )?;

                        let full_schema = (spec.schema)(&child_schema_ctx);
                        let mut fill_keys: Vec<String> = full_schema
                            .get("required")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if entry.use_tool == "verify_calculation"
                            && !fill_keys.iter().any(|k| k == "csv_path")
                        {
                            fill_keys.push("csv_path".to_owned());
                        }
                        let synth_step = RecipeStepDef {
                            id: format!("c{}", idx + 1),
                            tool: entry.use_tool.clone(),
                            title: entry.intent.clone(),
                            args: BTreeMap::new(),
                            fill: fill_keys,
                            hint: Some(entry.intent.clone()),
                            context: Vec::new(),
                            agent: Some(bot_id.to_owned()),
                            on_error: "abort".to_owned(),
                            effect: Some(spec.effect),
                        };

                        let mut child_ctx_summary = inputs_summary.clone();
                        if !step_outputs_summary.is_empty() {
                            child_ctx_summary.push_str("\nEarlier steps:\n");
                            child_ctx_summary.push_str(&step_outputs_summary);
                        }
                        if !child_schema_ctx.handles.is_empty() {
                            child_ctx_summary.push_str("\nAvailable files:\n");
                            for (h, rec) in &child_schema_ctx.handles {
                                child_ctx_summary
                                    .push_str(&format!("  {h}: {} ({})\n", rec.name, rec.path));
                            }
                        }

                        let filled_args = match fill_args_with_budget(
                            self.llm.as_ref(),
                            &synth_step,
                            &child_schema_ctx,
                            task,
                            &child_ctx_summary,
                            &mut parent_state.model_calls,
                            &mut parent_state.model_used,
                            Some((&child_budget, REPORT_BUDGET_RESERVE)),
                        )
                        .await
                        {
                            Ok((args, _)) => args,
                            Err(e) if e.code == "delegation_budget" => {
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "skipped",
                                        "agent_path": child_agent_path,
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
                                        "step_id": c_step_id,
                                        "status": "skipped",
                                        "summary": e.message,
                                        "output_preview": Value::Null,
                                        "agent_path": child_agent_path,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": 0u64,
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                child_remaining.push(format!(
                                    "{}: stopped before call (token budget)",
                                    entry.intent
                                ));
                                budget_hit = true;
                                break;
                            }
                            Err(e) => return Err(e),
                        };

                        let call_id =
                            format!("tc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                        self.emit_persisted(
                            run_id,
                            "tool_call",
                            json!({
                                "run_id": run_id,
                                "id": call_id,
                                "name": entry.use_tool,
                                "arguments": redact_value(&filled_args).sanitized,
                                "step_id": c_step_id,
                            }),
                        )?;

                        let step_timer = Instant::now();
                        let step_res = if entry.use_tool == "ask_agent" {
                            self.execute_ask_agent_tool(
                                run_id,
                                req,
                                &c_step_id,
                                &filled_args,
                                &child_agent_path,
                                depth + 1,
                                parent_state,
                                parent_pins,
                                &mut child_schema_ctx,
                                cancel,
                            )
                            .await
                        } else {
                            let child_evidence =
                                build_run_evidence(task, &child_facts, &BTreeMap::new());
                            let mail_ctx = MailToolCtx {
                                mail_config: &self.mail_config,
                                mail_transport: self.mail_transport.as_deref(),
                                mail_reader: self.mail_reader.as_deref(),
                                artifacts: self.artifacts.as_deref(),
                                run_artifacts: &parent_state.run_artifacts,
                                user_attachments: &parent_state.user_attachments,
                                evidence: &child_evidence,
                                facts: &child_facts,
                            };
                            let doc_ctx = DocToolCtx {
                                extractor: self.extractor.as_deref(),
                                tool_deps: self.tool_deps.as_deref(),
                                allow_vision: bot_id == "inspector",
                            };
                            let mut tool_ctx = ToolRunCtx {
                                host: self.host.as_ref(),
                                roots: &self.roots,
                                store: &self.store,
                                pins: parent_pins,
                                schema_ctx: &mut child_schema_ctx,
                                run_id,
                                step_id: &c_step_id,
                                user_id: &req.user_id,
                            };
                            preview_with_extra(
                                &entry.use_tool,
                                filled_args,
                                &mut tool_ctx,
                                Some(&mail_ctx),
                                Some(&doc_ctx),
                            )
                            .await
                        };

                        match step_res {
                            Ok(PreviewOutcome::Result { value, taint_added }) => {
                                child_taint.extend(taint_added.clone());
                                extract_facts_from_child_tool_result(
                                    &entry.use_tool,
                                    idx,
                                    &value,
                                    &mut child_facts,
                                );

                                let mut step_arts: Vec<String> = Vec::new();
                                if let Some(created) =
                                    value.get("created_artifacts").and_then(|v| v.as_array())
                                {
                                    for art in created {
                                        if let Some(id) = art.get("id").and_then(|v| v.as_str()) {
                                            step_arts.push(id.to_owned());
                                            child_artifacts.push(id.to_owned());
                                            if !parent_state.run_artifacts.iter().any(|a| a == id) {
                                                parent_state.run_artifacts.push(id.to_owned());
                                            }
                                            self.emit_persisted(
                                                run_id,
                                                "artifact",
                                                json!({
                                                    "run_id": run_id,
                                                    "step_id": c_step_id,
                                                    "id": id,
                                                    "kind": art.get("kind").cloned().unwrap_or(Value::Null),
                                                    "path": art.get("path").cloned().unwrap_or(Value::Null),
                                                    "sha256": art.get("sha256").cloned().unwrap_or(Value::Null),
                                                }),
                                            )?;
                                        }
                                    }
                                }

                                done_summaries.push(entry.intent.clone());
                                let out_s = serde_json::to_string(&value).unwrap_or_default();
                                let clipped: String = out_s.chars().take(2000).collect();
                                step_outputs_summary.push_str(&format!(
                                    "- {} ({}): {}\n",
                                    entry.use_tool, entry.intent, clipped
                                ));
                                if let Some(f) = value.get("file").and_then(|v| v.as_str()) {
                                    if let Some(t) = value.get("text").and_then(|v| v.as_str()) {
                                        let snip: String = t
                                            .lines()
                                            .filter(|l| !l.starts_with("---"))
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                            .chars()
                                            .take(200)
                                            .collect();
                                        if !snip.is_empty() && child_findings.len() < 8 {
                                            child_findings.push(crate::ring::types::AgentFinding {
                                                claim: wrap_evidence(&snip),
                                                source: f.to_owned(),
                                            });
                                        }
                                    }
                                }

                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "done",
                                        "agent_path": child_agent_path,
                                        "artifact_ids": step_arts,
                                        "taint_added": taint_added,
                                        "error": Value::Null,
                                    }),
                                )?;
                                self.emit_persisted(
                                    run_id,
                                    "step_result",
                                    json!({
                                        "run_id": run_id,
                                        "step_id": c_step_id,
                                        "status": "done",
                                        "summary": entry.intent,
                                        "output_preview": value,
                                        "agent_path": child_agent_path,
                                        "artifacts": step_arts,
                                        "taint_added": taint_added,
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": Value::Null,
                                    }),
                                )?;
                            }
                            Ok(PreviewOutcome::Approval { .. }) => {
                                return Err(RingError::policy_denied(
                                    "child runs cannot trigger approval actions",
                                ));
                            }
                            Err(e) => {
                                self.record_audit(
                                    run_id,
                                    &req.user_id,
                                    &req.client,
                                    "ring_step_result",
                                    json!({
                                        "step_id": c_step_id,
                                        "tool": entry.use_tool,
                                        "status": "failed",
                                        "agent_path": child_agent_path,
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
                                        "step_id": c_step_id,
                                        "status": "failed",
                                        "summary": e.message,
                                        "output_preview": Value::Null,
                                        "agent_path": child_agent_path,
                                        "artifacts": [],
                                        "taint_added": [],
                                        "duration_ms": step_timer.elapsed().as_millis() as u64,
                                        "error": { "code": e.code, "message": e.message },
                                    }),
                                )?;
                                return Err(e);
                            }
                        }
                    }
                }

                let tokens_used_before_report = child_budget.spent();
                let report = if budget_hit {
                    budget_exceeded_report(BudgetExceededContext {
                        done_summaries: &done_summaries,
                        findings: child_findings,
                        tables: child_tables,
                        artifacts: child_artifacts,
                        remaining: child_remaining,
                        facts: child_facts,
                        tokens_used: tokens_used_before_report,
                        budget,
                    })
                } else {
                    match call_child_report_with_budget(
                        self.llm.as_ref(),
                        &persona,
                        task,
                        &step_outputs_summary,
                        &child_remaining,
                        &mut parent_state.model_calls,
                        &mut parent_state.model_used,
                        Some((&child_budget, 0)),
                    )
                    .await
                    {
                        Ok((mut rep, _)) => {
                            rep.tables = child_tables;
                            rep.artifacts = child_artifacts;
                            rep.facts = child_facts;
                            if !child_remaining.is_empty() && rep.remaining.is_empty() {
                                rep.remaining = child_remaining;
                            }
                            let spent = child_budget.spent();
                            if spent > budget {
                                budget_exceeded_report(BudgetExceededContext {
                                    done_summaries: &done_summaries,
                                    findings: rep.findings,
                                    tables: rep.tables,
                                    artifacts: rep.artifacts,
                                    remaining: rep.remaining,
                                    facts: rep.facts,
                                    tokens_used: spent,
                                    budget,
                                })
                            } else {
                                rep
                            }
                        }
                        Err(e) if e.code == "delegation_budget" => {
                            budget_exceeded_report(BudgetExceededContext {
                                done_summaries: &done_summaries,
                                findings: child_findings,
                                tables: child_tables,
                                artifacts: child_artifacts,
                                remaining: child_remaining,
                                facts: child_facts,
                                tokens_used: child_budget.spent(),
                                budget,
                            })
                        }
                        Err(e) => return Err(e),
                    }
                };

                Ok((report, child_budget.spent()))
            })
            .await;

            match exec_res {
                Ok(Ok((report, tokens_used))) => {
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": if report.ok { "finished" } else { "budget_stopped" },
                            "tokens_used": tokens_used,
                        }),
                    )?;
                    self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "finished",
                            "depth": depth,
                            "tokens_used": tokens_used,
                            "report": report,
                        }),
                    )?;
                    Ok((report, delegation_id))
                }
                Ok(Err(e)) => {
                    let spent = child_budget.spent();
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": "failed",
                            "tokens_used": spent,
                        }),
                    )?;
                    let _ = self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "failed",
                            "depth": depth,
                            "tokens_used": spent,
                            "report": Value::Null,
                        }),
                    );
                    Err(e)
                }
                Err(_) => {
                    let spent = child_budget.spent();
                    let err = RingError::new("timeout", "sub-agent exceeded 120s wall clock limit");
                    self.record_audit(
                        run_id,
                        &req.user_id,
                        &req.client,
                        "ring_delegation",
                        json!({
                            "delegation_id": delegation_id,
                            "bot_id": bot_id,
                            "depth": depth,
                            "status": "timeout",
                            "tokens_used": spent,
                        }),
                    )?;
                    let _ = self.emit_persisted(
                        run_id,
                        "delegation",
                        json!({
                            "run_id": run_id,
                            "delegation_id": delegation_id,
                            "parent_step_id": parent_step_id,
                            "agent_path": child_agent_path,
                            "bot_id": bot_id,
                            "task": task,
                            "status": "failed",
                            "depth": depth,
                            "tokens_used": spent,
                            "report": Value::Null,
                        }),
                    );
                    Err(err)
                }
            }
        })
    }
}

enum EmailSendOutcome {
    Sent(Value),
    UserUndone,
    RunCancelled,
}

fn resolve_contact_slot_if_needed(
    store: &RingStore,
    user_id: &str,
    sdef: &SlotDef,
    val: Value,
    allow_direct_email: bool,
    missing_required_msg: &mut Option<String>,
) -> RingResult<Value> {
    if val.is_null() {
        return Ok(val);
    }
    match sdef.slot_type.as_str() {
        "contact" => {
            let Some(words) = val.as_str() else {
                return Ok(val);
            };
            if allow_direct_email && words.contains('@') {
                if let Ok(addr) = extract_bare_email_from_header(words) {
                    return Ok(Value::String(addr));
                }
            }
            match resolve_contact_words(store, user_id, words)? {
                ContactResolution::One(c) => Ok(Value::String(c.email)),
                ContactResolution::Zero | ContactResolution::Ambiguous(_) => {
                    if missing_required_msg.is_none() {
                        *missing_required_msg = Some(if allow_direct_email {
                            format!(
                                "I could not tell who \"{words}\" is. Add the contact or use an email address."
                            )
                        } else {
                            format!("I could not resolve \"{words}\" to a saved contact.")
                        });
                    }
                    Ok(Value::Null)
                }
            }
        }
        "contact_list" => {
            let Some(arr) = val.as_array() else {
                return Ok(val);
            };
            let mut resolved = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(words) = item.as_str() else {
                    continue;
                };
                if words.contains('@') {
                    if let Ok(addr) = extract_bare_email_from_header(words) {
                        resolved.push(Value::String(addr));
                        continue;
                    }
                }
                match resolve_contact_words(store, user_id, words)? {
                    ContactResolution::One(c) => resolved.push(Value::String(c.email)),
                    ContactResolution::Zero | ContactResolution::Ambiguous(_) => {
                        if missing_required_msg.is_none() {
                            *missing_required_msg = Some(format!(
                                "I could not tell who \"{words}\" is. Add the contact or use an email address."
                            ));
                        }
                        return Ok(Value::Null);
                    }
                }
            }
            Ok(Value::Array(resolved))
        }
        _ => Ok(val),
    }
}

fn is_latest_request(prompt: &str) -> bool {
    let words: Vec<_> = prompt
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().any(|word| {
        ["latest", "last", "newest"]
            .iter()
            .any(|term| word.eq_ignore_ascii_case(term))
    }) || words
        .windows(2)
        .any(|pair| pair[0].eq_ignore_ascii_case("most") && pair[1].eq_ignore_ascii_case("recent"))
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
        if ctx_item == "facts" {
            if !state.facts.is_empty() {
                out.push_str("facts (use {{name}} placeholders; never invent numbers):\n");
                for (k, v) in &state.facts {
                    out.push_str(&format!("  {k} = {v}\n"));
                }
            }
            continue;
        }
        if let Some((step_id, key)) = ctx_item.split_once('.') {
            if let Some(step_val) = state.step_outputs.get(step_id) {
                if let Some(sub) = step_val.get(key) {
                    if let Some(arr) = sub.as_array() {
                        if let Some(formatted) = format_file_context_lines(arr) {
                            out.push_str(&format!("{ctx_item}:\n{formatted}"));
                            continue;
                        }
                    }
                    let wrapped = wrap_untrusted_context_value(sub);
                    let s = serde_json::to_string(&wrapped).unwrap_or_default();
                    let clipped: String = s.chars().take(3000).collect();
                    out.push_str(&format!("{ctx_item}: {clipped}\n"));
                }
            }
        } else if let Some(step_val) = state.step_outputs.get(ctx_item) {
            let wrapped = wrap_untrusted_context_value(step_val);
            let s = serde_json::to_string(&wrapped).unwrap_or_default();
            let clipped: String = s.chars().take(3000).collect();
            out.push_str(&format!("{ctx_item}: {clipped}\n"));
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
