//! Dive execution loop implementing every PLAN §3.3 rule against the frozen
//! [`Desktop`] and [`DivePolicy`] seams.

use crate::dive::events::{
    DiveActionEvent, DiveDoneEvent, DiveSseEvent, DiveStateEvent,
};
use crate::dive::grammar::parse_reply;
use crate::dive::instant::{match_instant, match_instant_read, match_instant_with_elements};
use crate::dive::prompt::{
    build_user_message, build_verify_prompt_with_uia, TurnContext, SYSTEM_PROMPT,
};
use crate::dive::seam::{DivePolicy, GateVerdict, Lease, PolicyError, RevokeReason, RunRequest};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sovereign_dive::{ActOutcome, Command, Desktop, DiveError, DiveResult, Mode, Observation, OpenTarget, Settle, Target};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const REFUSED_TURNS_LIMIT: u32 = 3;
const REPEAT_WINDOW_TURNS: u32 = 4;

#[derive(Debug, Clone)]
pub struct DiveLoopConfig {
    pub max_turns: u32,
    pub max_seconds: u64,
    pub max_tokens: u32,
    pub confirm_timeout_secs: u64,
    pub settle_timeout: Duration,
}

impl Default for DiveLoopConfig {
    fn default() -> Self {
        Self {
            max_turns: 12,
            max_seconds: 180,
            max_tokens: 300,
            confirm_timeout_secs: 15,
            settle_timeout: Duration::from_millis(900),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelClaim {
    Done,
    Fail,
    None,
}

impl ModelClaim {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelClaim::Done => "done",
            ModelClaim::Fail => "fail",
            ModelClaim::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiveRunStatus {
    Done,
    DoneUnverified,
    Stopped,
    CouldNot,
    Stuck,
    Timeout,
}

impl DiveRunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiveRunStatus::Done => "done",
            DiveRunStatus::DoneUnverified => "done_unverified",
            DiveRunStatus::Stopped => "stopped",
            DiveRunStatus::CouldNot => "could_not",
            DiveRunStatus::Stuck => "stuck",
            DiveRunStatus::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub system_prompt: String,
    pub user_message: String,
    pub frame_jpeg: Vec<u8>,
    pub max_tokens: u32,
}

#[derive(Debug, Clone)]
pub struct TurnOutput {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct VerifyOutput {
    pub complete: bool,
    pub reason: String,
}

#[async_trait]
pub trait DiveVlm: Send + Sync {
    async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput>;
    async fn verify_completion(
        &self,
        system_prompt: &str,
        user_message: &str,
        frame_jpeg: &[u8],
    ) -> DiveResult<VerifyOutput>;
    fn swap_count(&self) -> u32 {
        0
    }
}

#[derive(Debug, Clone)]
pub struct DiveRunResult {
    pub run_id: String,
    pub status: DiveRunStatus,
    pub model_claim: ModelClaim,
    pub model_summary: Option<String>,
    pub verified: Option<bool>,
    pub verify_reason: Option<String>,
    pub turns: u32,
    pub elapsed_ms: u64,
    pub model_swaps: u32,
    /// Always `true` — Dive runs are tainted and never write memory.
    pub tainted: bool,
    pub memory_writes: u32,
    /// Transient in-memory tracking of typed-text commands (never persisted or emitted on SSE).
    pub had_typed_input: bool,
    pub typed_inputs: Vec<String>,
    /// Final target window/app at run end (tracks confirmed retargets & opened apps).
    pub final_target: Target,
    pub final_target_app: String,
    pub events: Vec<DiveSseEvent>,
}

/// Remap an element-targeting command from `base_obs` onto a freshly observed
/// `fresh_obs` by matching unique safe non-password `(role, name)`.
/// Returns `None` if the element disappeared, became ambiguous, is a password
/// field, or moved into a modal dialog unexpectedly (caller aborts batch safely).
fn remap_command_to_fresh_obs(
    cmd: &Command,
    base_obs: &Observation,
    fresh_obs: &Observation,
) -> Option<Command> {
    let orig_id = match cmd.element_id() {
        Some(id) => id,
        None => return Some(cmd.clone()),
    };
    let orig = base_obs.element(orig_id)?;
    if orig.is_password || orig.name.trim().is_empty() {
        return None;
    }
    let mut matched: Option<u32> = None;
    for cand in &fresh_obs.elements {
        if cand.is_password || !cand.enabled || (cand.in_dialog && !orig.in_dialog) {
            continue;
        }
        if cand.role == orig.role && cand.name == orig.name {
            if matched.is_some() {
                return None;
            }
            matched = Some(cand.id);
        }
    }
    let new_id = matched?;
    Some(match cmd {
        Command::Press { .. } => Command::Press { target_el: new_id },
        Command::TypeEl { text, .. } => Command::TypeEl {
            target_el: new_id,
            text: text.clone(),
        },
        Command::Focus { .. } => Command::Focus { target_el: new_id },
        Command::Scroll {
            target: sovereign_dive::ScrollTarget::Element { .. },
            direction,
            amount,
        } => Command::Scroll {
            target: sovereign_dive::ScrollTarget::Element { id: new_id },
            direction: *direction,
            amount: *amount,
        },
        other => other.clone(),
    })
}

fn record_typed_input(cmd: &Command, had_typed_input: &mut bool, typed_inputs: &mut Vec<String>) {
    match cmd {
        Command::TypeEl { text, .. } | Command::TypeText { text } => {
            *had_typed_input = true;
            if !text.is_empty() {
                typed_inputs.push(text.clone());
            }
        }
        _ => {}
    }
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

fn lease_rfc3339(lease: &Lease) -> String {
    DateTime::<Utc>::from_timestamp_millis(lease.expires_at_ms.min(i64::MAX as u64) as i64)
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(now_rfc3339)
}

fn command_key(cmd: &Command) -> String {
    serde_json::to_string(cmd).unwrap_or_else(|_| cmd.verb_name().to_string())
}

fn format_raw_redacted(cmd: &Command) -> String {
    match cmd {
        Command::Press { target_el } => format!("press #{target_el}"),
        Command::TypeEl { target_el, text } => format!("type #{target_el} <{} chars>", text.len()),
        Command::Focus { target_el } => format!("focus #{target_el}"),
        Command::Click {
            x,
            y,
            button,
            double,
        } => {
            let mut s = format!("click {x} {y}");
            if *button == sovereign_dive::ClickButton::Right {
                s.push_str(" right");
            }
            if *double {
                s.push_str(" double");
            }
            s
        }
        Command::TypeText { text } => format!("type <{} chars>", text.len()),
        Command::Key { keys } => format!("key {}", keys.join("+")),
        Command::Scroll {
            direction, amount, ..
        } => format!(
            "scroll {} {amount}",
            match direction {
                sovereign_dive::ScrollDir::Up => "up",
                sovereign_dive::ScrollDir::Down => "down",
            }
        ),
        Command::Open { target } => match target {
            sovereign_dive::OpenTarget::App { name } => format!("open \"{name}\""),
            sovereign_dive::OpenTarget::Url { url } => format!("open \"{url}\""),
        },
        Command::Wait { ms } => format!("wait {ms}"),
        Command::Inspect { x, y, w, h } => format!("inspect {x} {y} {w} {h}"),
        Command::Ask { question } => format!("ask \"{question}\""),
        Command::Say { text } => format!("say \"{text}\""),
        Command::Done { summary } => format!("done \"{summary}\""),
        Command::Fail { reason } => format!("fail \"{reason}\""),
    }
}

fn humanize_command(cmd: &Command, el_name: Option<&str>) -> String {
    match cmd {
        Command::Press { target_el } => match el_name {
            Some(name) if !name.is_empty() => format!("Pressed {name}"),
            _ => format!("Pressed control #{target_el}"),
        },
        Command::TypeEl { target_el, text } => match el_name {
            Some(name) if !name.is_empty() => format!("Typed {} chars into {name}", text.len()),
            _ => format!("Typed {} chars into control #{target_el}", text.len()),
        },
        Command::Focus { target_el } => match el_name {
            Some(name) if !name.is_empty() => format!("Focused {name}"),
            _ => format!("Focused control #{target_el}"),
        },
        Command::Click { x, y, double, .. } => {
            if *double {
                format!("Double-clicked at ({x}, {y})")
            } else {
                format!("Clicked at ({x}, {y})")
            }
        }
        Command::TypeText { text } => format!("Typed {} chars", text.len()),
        Command::Key { keys } => format!("Pressed {}", keys.join("+")),
        Command::Scroll {
            direction, amount, ..
        } => format!(
            "Scrolled {} {amount}",
            match direction {
                sovereign_dive::ScrollDir::Up => "up",
                sovereign_dive::ScrollDir::Down => "down",
            }
        ),
        Command::Open { target } => match target {
            sovereign_dive::OpenTarget::App { name } => format!("Opened {name}"),
            sovereign_dive::OpenTarget::Url { url } => format!("Opened {url}"),
        },
        Command::Wait { ms } => format!("Waited {ms} ms"),
        Command::Inspect { .. } => "Inspected closer region".into(),
        Command::Ask { question } => question.clone(),
        Command::Say { text } => text.clone(),
        Command::Done { summary } => summary.clone(),
        Command::Fail { reason } => reason.clone(),
    }
}

/// Redacted `dive_action` audit payload (typed text stays as length + SHA-256 only).
#[derive(Debug, Clone)]
pub struct DiveActionAudit {
    pub run_id: String,
    pub turn: u32,
    pub seq: u64,
    pub verb: String,
    pub mode: String,
    pub target_app: String,
    pub target_role: Option<String>,
    pub target_name: Option<String>,
    pub gate_verdict: String,
    pub outcome: String,
    pub settle: String,
    pub typed_len: Option<usize>,
    pub typed_sha256: Option<String>,
}

/// Redacted `dive_instant_command` audit payload (Q3 fast-path audit).
#[derive(Debug, Clone)]
pub struct DiveInstantAudit {
    pub run_id: String,
    pub verb: String,
    pub mode: String,
    pub target_app: String,
    pub gate_verdict: String,
    pub outcome: String,
    pub typed_len: Option<usize>,
    pub typed_sha256: Option<String>,
}

/// Optional OS window resolver used after `open "App"` succeeds so a multi-step
/// run can request owner approval before retargeting the newly launched app.
/// Keeps the `Desktop` and `DivePolicy` trait seams frozen.
#[async_trait]
pub trait TargetResolver: Send + Sync {
    /// Capture matching window HWNDs before launching `app_name`.
    fn snapshot_windows(&self, app_name: &str) -> Vec<usize>;

    /// Resolve a safe (non-MAOS, non-protected) window opened by `open "app_name"`.
    async fn resolve_opened_target(
        &self,
        app_name: &str,
        before_hwnds: &[usize],
    ) -> Option<(Target, String)>;
}

/// Optional side-channel hooks for redacted audit emission, confirmed target handoff,
/// and ephemeral in-memory session context (never persisted to Ring memory).
#[derive(Default, Clone)]
pub struct DiveLoopHooks {
    pub on_action_audit: Option<Arc<dyn Fn(DiveActionAudit) + Send + Sync>>,
    pub on_instant_audit: Option<Arc<dyn Fn(DiveInstantAudit) + Send + Sync>>,
    pub target_resolver: Option<Arc<dyn TargetResolver>>,
    /// Recent completed steps from the same in-memory Dive session (capped in prompt).
    pub prior_steps: Vec<String>,
}

/// Run one Dive task against the frozen `Desktop` and `DivePolicy` boundaries.
/// Enforces every PLAN §3.3 rule: tainted runs never write memory, system block
/// is byte-identical across turns, `obs_id` consumed per act, repeat guard,
/// 3 refused turns -> `could_not`, no-op `done` refused, claim vs verify recorded
/// separately, and zero auto-retries of side effects.
#[allow(clippy::too_many_arguments)]
pub async fn run_dive(
    req: &RunRequest,
    cfg: &DiveLoopConfig,
    desktop: Arc<dyn Desktop>,
    policy: Arc<dyn DivePolicy>,
    vlm: Arc<dyn DiveVlm>,
    cancel: Arc<AtomicBool>,
    on_event: impl Fn(DiveSseEvent) + Send + Sync,
) -> DiveRunResult {
    run_dive_with_hooks(
        req,
        cfg,
        desktop,
        policy,
        vlm,
        cancel,
        DiveLoopHooks::default(),
        on_event,
    )
    .await
}

/// Same as [`run_dive`], with optional redacted audit callbacks and a
/// [`TargetResolver`] for owner-confirmed retargeting after `open "App"`.
#[allow(clippy::too_many_arguments)]
pub async fn run_dive_with_hooks(
    req: &RunRequest,
    cfg: &DiveLoopConfig,
    desktop: Arc<dyn Desktop>,
    policy: Arc<dyn DivePolicy>,
    vlm: Arc<dyn DiveVlm>,
    cancel: Arc<AtomicBool>,
    hooks: DiveLoopHooks,
    on_event: impl Fn(DiveSseEvent) + Send + Sync,
) -> DiveRunResult {
    let start = Instant::now();
    let swaps_start = vlm.swap_count();
    let mut events = Vec::new();
    let mut emit = |evt: DiveSseEvent| {
        on_event(evt.clone());
        events.push(evt);
    };

    let mut active_target = req.target;
    let mut active_target_app = req.target_app.clone();

    let emit_state = |emit: &mut dyn FnMut(DiveSseEvent),
                      state: &str,
                      turn: u32,
                      lease: Option<&Lease>,
                      target_app: &str,
                      reason: Option<String>| {
        emit(DiveSseEvent::DiveState(DiveStateEvent {
            run_id: Some(req.run_id.clone()),
            state: state.to_string(),
            mode: req.mode.as_str().to_string(),
            target_app: Some(target_app.to_string()),
            turn,
            max_turns: cfg.max_turns,
            lease_expires_at: lease.map(lease_rfc3339),
            reason,
            ts: now_rfc3339(),
        }));
    };

    let mut lease = match policy.grant_run(req).await {
        Ok(l) => l,
        Err(err) => {
            let (status, reason) = match err {
                PolicyError::Denied => (DiveRunStatus::Stopped, "Run denied by owner".to_string()),
                PolicyError::TimedOut => {
                    (DiveRunStatus::Stopped, "Run approval timed out".to_string())
                }
                PolicyError::ProtectedApp(app) => (
                    DiveRunStatus::CouldNot,
                    format!("Protected application: {app}"),
                ),
                PolicyError::MaosWindow => (
                    DiveRunStatus::CouldNot,
                    "MAOS-owned windows are excluded".to_string(),
                ),
                PolicyError::Unauthorized => {
                    (DiveRunStatus::Stopped, "Unauthorized caller".to_string())
                }
            };
            emit_state(
                &mut emit,
                status.as_str(),
                0,
                None,
                &active_target_app,
                Some(reason.clone()),
            );
            emit(DiveSseEvent::DiveDone(DiveDoneEvent {
                run_id: req.run_id.clone(),
                status: status.as_str().to_string(),
                model_claim: ModelClaim::None.as_str().to_string(),
                model_summary: None,
                verified: None,
                verify_reason: Some(reason.clone()),
                turns: 0,
                elapsed_ms: start.elapsed().as_millis() as u64,
                model_swaps: vlm.swap_count().saturating_sub(swaps_start),
                ts: now_rfc3339(),
            }));
            return DiveRunResult {
                run_id: req.run_id.clone(),
                status,
                model_claim: ModelClaim::None,
                model_summary: None,
                verified: None,
                verify_reason: Some(reason),
                turns: 0,
                elapsed_ms: start.elapsed().as_millis() as u64,
                model_swaps: vlm.swap_count().saturating_sub(swaps_start),
                tainted: true,
                memory_writes: 0,
                had_typed_input: false,
                typed_inputs: Vec::new(),
                final_target: active_target,
                final_target_app: active_target_app,
                events,
            };
        }
    };

    let mut action_seq = 0u64;
    let mut confirmed_log: Vec<String> = Vec::new();
    let mut feedback: Vec<String> = Vec::new();
    let mut recent_mutating: VecDeque<(u32, String)> = VecDeque::new();
    let mut consecutive_refused_turns = 0u32;
    let mut last_mutating_unchanged = false;
    let mut inspect_note: Option<String> = None;
    let mut turns = 0u32;
    let mut model_claim = ModelClaim::None;
    let mut model_summary: Option<String> = None;
    let mut verified: Option<bool> = None;
    let mut verify_reason: Option<String> = None;
    let mut final_status = DiveRunStatus::Timeout;
    let mut revoke_reason = RevokeReason::RunEnd;
    let mut had_typed_input = false;
    let mut typed_inputs: Vec<String> = Vec::new();

    // Observe once upfront only if match_instant didn't fire; reused for
    // match_instant_read, match_instant_with_elements, AND Turn 1 (zero double observe).
    let mut pre_obs: Option<Observation> = None;
    let mut instant_cmd_opt = match_instant(&req.task);
    if instant_cmd_opt.is_none() && !cancel.load(Ordering::Relaxed) && policy.lease_alive(&lease) {
        let obs_res = {
            let desktop = desktop.clone();
            let target = active_target;
            tokio::task::spawn_blocking(move || desktop.observe(target))
                .await
                .unwrap_or_else(|e| Err(DiveError::Internal(format!("observe task failed: {e}"))))
        };
        if let Ok(obs) = obs_res {
            if let Some(read_hit) = match_instant_read(&req.task, &obs.elements) {
                turns = 1;
                let summary = format!("{}: {}", read_hit.name, read_hit.text);
                action_seq += 1;
                if let Some(ref cb) = hooks.on_instant_audit {
                    cb(DiveInstantAudit {
                        run_id: req.run_id.clone(),
                        verb: "read".into(),
                        mode: req.mode.as_str().into(),
                        target_app: active_target_app.clone(),
                        gate_verdict: "allow".into(),
                        outcome: "read".into(),
                        typed_len: None,
                        typed_sha256: None,
                    });
                }
                if let Some(ref cb) = hooks.on_action_audit {
                    cb(DiveActionAudit {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: "read".into(),
                        mode: req.mode.as_str().into(),
                        target_app: active_target_app.clone(),
                        target_role: Some(read_hit.role.clone()),
                        target_name: Some(read_hit.name.clone()),
                        gate_verdict: "allow".into(),
                        outcome: "read".into(),
                        settle: "na".into(),
                        typed_len: None,
                        typed_sha256: None,
                    });
                }
                emit(DiveSseEvent::DiveAction(DiveActionEvent {
                    run_id: req.run_id.clone(),
                    turn: turns,
                    seq: action_seq,
                    verb: "read".into(),
                    human_summary: summary.clone(),
                    raw_line: format!("read #{} \"{}\"", read_hit.element_id, read_hit.name),
                    target_role: Some(read_hit.role),
                    target_name: Some(read_hit.name),
                    gate_verdict: "allow".into(),
                    outcome: "read".into(),
                    settle: "na".into(),
                    typed_len: None,
                    ts: now_rfc3339(),
                }));
                policy.revoke(&lease, RevokeReason::RunEnd);
                let elapsed_ms = start.elapsed().as_millis() as u64;
                let model_swaps = vlm.swap_count().saturating_sub(swaps_start);
                emit_state(
                    &mut emit,
                    DiveRunStatus::Done.as_str(),
                    turns,
                    None,
                    &active_target_app,
                    None,
                );
                emit(DiveSseEvent::DiveDone(DiveDoneEvent {
                    run_id: req.run_id.clone(),
                    status: DiveRunStatus::Done.as_str().into(),
                    model_claim: ModelClaim::Done.as_str().into(),
                    model_summary: Some(summary.clone()),
                    verified: Some(true),
                    verify_reason: Some("read directly from UIA element".into()),
                    turns,
                    elapsed_ms,
                    model_swaps,
                    ts: now_rfc3339(),
                }));
                return DiveRunResult {
                    run_id: req.run_id.clone(),
                    status: DiveRunStatus::Done,
                    model_claim: ModelClaim::Done,
                    model_summary: Some(summary),
                    verified: Some(true),
                    verify_reason: Some("read directly from UIA element".into()),
                    turns,
                    elapsed_ms,
                    model_swaps,
                    tainted: true,
                    memory_writes: 0,
                    had_typed_input: false,
                    typed_inputs: Vec::new(),
                    final_target: active_target,
                    final_target_app: active_target_app,
                    events,
                };
            }
            instant_cmd_opt = match_instant_with_elements(&req.task, &obs.elements);
            pre_obs = Some(obs);
        }
    }

    // Instant-command fast path (zero LLM call, still gated & audited).
    if let Some(instant_cmd) = instant_cmd_opt {
        record_typed_input(&instant_cmd, &mut had_typed_input, &mut typed_inputs);
        turns = 1;
        emit_state(&mut emit, "working", turns, Some(&lease), &active_target_app, None);
        if cancel.load(Ordering::Relaxed) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Stop;
            verify_reason = Some("Stopped by owner".into());
        } else if !policy.lease_alive(&lease) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Timeout;
        } else {
            let obs_res = match pre_obs.take() {
                Some(obs) => Ok(obs),
                None => {
                    let desktop = desktop.clone();
                    let target = active_target;
                    tokio::task::spawn_blocking(move || desktop.observe(target))
                        .await
                        .unwrap_or_else(|e| {
                            Err(DiveError::Internal(format!("observe task failed: {e}")))
                        })
                }
            };
            match obs_res {
                Ok(obs) => {
                    let target_el = instant_cmd.element_id().and_then(|id| obs.element(id));
                    let opened_app_name = match &instant_cmd {
                        Command::Open {
                            target: OpenTarget::App { name },
                        } => Some(name.clone()),
                        _ => None,
                    };
                    let before_hwnds = match (&opened_app_name, &hooks.target_resolver) {
                        (Some(app_name), Some(resolver)) => resolver.snapshot_windows(app_name),
                        _ => Vec::new(),
                    };
                    let verdict = policy.assess(&instant_cmd, target_el, &obs);
                    let allowed = match &verdict {
                        GateVerdict::Allow => true,
                        GateVerdict::Confirm { reason } => {
                            emit_state(
                                &mut emit,
                                "needs_you",
                                turns,
                                Some(&lease),
                                &active_target_app,
                                Some(reason.clone()),
                            );
                            let ok = policy.confirm_action(&lease, &instant_cmd, reason).await;
                            emit_state(&mut emit, "working", turns, Some(&lease), &active_target_app, None);
                            ok
                        }
                        GateVerdict::Deny { .. } => false,
                    };
                    let (gate_label, outcome_str, settle_str) = if cancel.load(Ordering::Relaxed) {
                        final_status = DiveRunStatus::Stopped;
                        revoke_reason = RevokeReason::Stop;
                        verify_reason = Some("Stopped by owner".into());
                        ("allow", "stopped".to_string(), "na")
                    } else if !allowed {
                        final_status = DiveRunStatus::Stopped;
                        if let GateVerdict::Deny { reason } = &verdict {
                            verify_reason = Some(reason.clone());
                            model_summary = Some(reason.clone());
                        }
                        (
                            match verdict {
                                GateVerdict::Deny { .. } => "deny",
                                _ => "confirm",
                            },
                            "denied".to_string(),
                            "na",
                        )
                    } else {
                        let act_res = {
                            let desktop = desktop.clone();
                            let obs_id = obs.obs_id.clone();
                            let cmd = instant_cmd.clone();
                            let mode = req.mode;
                            tokio::task::spawn_blocking(move || desktop.act(&obs_id, &cmd, mode))
                                .await
                                .unwrap_or_else(|e| {
                                    Err(DiveError::Internal(format!("act task failed: {e}")))
                                })
                        };
                        match act_res {
                            Ok(ActOutcome::Applied { .. }) => {
                                final_status = DiveRunStatus::Done;
                                model_claim = ModelClaim::Done;
                                model_summary = Some(humanize_command(
                                    &instant_cmd,
                                    target_el.map(|e| e.name.as_str()),
                                ));
                                // For `open "App"`, skip settling the OLD window (saves ~900-1200ms)
                                // and immediately track the newly launched window so the next
                                // command (e.g. "add 7 + 7") auto-targets it seamlessly.
                                if let Some(app_name) = opened_app_name.as_deref() {
                                    if let Some(resolver) = hooks.target_resolver.as_ref() {
                                        if let Some((new_target, new_app)) = resolver
                                            .resolve_opened_target(app_name, &before_hwnds)
                                            .await
                                        {
                                            active_target = new_target;
                                            active_target_app = new_app;
                                        }
                                    }
                                    ("allow", "applied".to_string(), "na")
                                } else {
                                    let settle = {
                                        let desktop = desktop.clone();
                                        let obs_before = obs.clone();
                                        let timeout = cfg.settle_timeout;
                                        tokio::task::spawn_blocking(move || {
                                            desktop.settle(&obs_before, timeout).is_changed()
                                        })
                                        .await
                                        .unwrap_or(false)
                                    };
                                    (
                                        "allow",
                                        "applied".to_string(),
                                        if settle { "changed" } else { "unchanged" },
                                    )
                                }
                            }
                            Ok(ActOutcome::DryRun { description }) => {
                                final_status = DiveRunStatus::Done;
                                model_claim = ModelClaim::Done;
                                model_summary = Some(format!("Dry run: {description}"));
                                ("allow", "dry_run".to_string(), "na")
                            }
                            Ok(ActOutcome::Refused { reason, .. }) => {
                                final_status = DiveRunStatus::CouldNot;
                                verify_reason = Some(reason.clone());
                                model_summary = Some(reason.clone());
                                ("allow", "refused".to_string(), "na")
                            }
                            Ok(other) => {
                                let msg = format!("{other:?}");
                                final_status = DiveRunStatus::CouldNot;
                                verify_reason = Some(msg.clone());
                                model_summary = Some(msg.clone());
                                ("allow", msg, "na")
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                final_status = DiveRunStatus::CouldNot;
                                verify_reason = Some(msg.clone());
                                model_summary = Some(msg.clone());
                                ("allow", msg, "na")
                            }
                        }
                    };
                    action_seq += 1;
                    let digest = instant_cmd.typed_text_digest();
                    if let Some(ref cb) = hooks.on_instant_audit {
                        cb(DiveInstantAudit {
                            run_id: req.run_id.clone(),
                            verb: instant_cmd.verb_name().into(),
                            mode: req.mode.as_str().into(),
                            target_app: active_target_app.clone(),
                            gate_verdict: gate_label.into(),
                            outcome: outcome_str.clone(),
                            typed_len: digest.as_ref().map(|(l, _)| *l),
                            typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                        });
                    }
                    if let Some(ref cb) = hooks.on_action_audit {
                        cb(DiveActionAudit {
                            run_id: req.run_id.clone(),
                            turn: turns,
                            seq: action_seq,
                            verb: instant_cmd.verb_name().into(),
                            mode: req.mode.as_str().into(),
                            target_app: active_target_app.clone(),
                            target_role: target_el.map(|e| e.role.clone()),
                            target_name: target_el.map(|e| e.name.clone()),
                            gate_verdict: gate_label.into(),
                            outcome: outcome_str.clone(),
                            settle: settle_str.into(),
                            typed_len: digest.as_ref().map(|(l, _)| *l),
                            typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                        });
                    }
                    emit(DiveSseEvent::DiveAction(DiveActionEvent {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: instant_cmd.verb_name().into(),
                        human_summary: humanize_command(
                            &instant_cmd,
                            target_el.map(|e| e.name.as_str()),
                        ),
                        raw_line: format_raw_redacted(&instant_cmd),
                        target_role: target_el.map(|e| e.role.clone()),
                        target_name: target_el.map(|e| e.name.clone()),
                        gate_verdict: gate_label.into(),
                        outcome: outcome_str,
                        settle: settle_str.into(),
                        typed_len: digest.map(|(l, _)| l),
                        ts: now_rfc3339(),
                    }));
                }
                Err(err) => {
                    final_status = DiveRunStatus::CouldNot;
                    let msg = format!("Could not observe target window: {err}");
                    verify_reason = Some(msg.clone());
                    model_summary = Some(msg);
                }
            }
        }
        policy.revoke(&lease, revoke_reason);
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let model_swaps = vlm.swap_count().saturating_sub(swaps_start);
        emit_state(
            &mut emit,
            final_status.as_str(),
            turns,
            None,
            &active_target_app,
            verify_reason.clone(),
        );
        emit(DiveSseEvent::DiveDone(DiveDoneEvent {
            run_id: req.run_id.clone(),
            status: final_status.as_str().into(),
            model_claim: model_claim.as_str().into(),
            model_summary: model_summary.clone(),
            verified,
            verify_reason: verify_reason.clone(),
            turns,
            elapsed_ms,
            model_swaps,
            ts: now_rfc3339(),
        }));
        return DiveRunResult {
            run_id: req.run_id.clone(),
            status: final_status,
            model_claim,
            model_summary,
            verified,
            verify_reason,
            turns,
            elapsed_ms,
            model_swaps,
            tainted: true,
            memory_writes: 0,
            had_typed_input,
            typed_inputs,
            final_target: active_target,
            final_target_app: active_target_app,
            events,
        };
    }

    'run: while turns < cfg.max_turns {
        if cancel.load(Ordering::Relaxed) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Stop;
            break;
        }
        if start.elapsed().as_secs() >= cfg.max_seconds {
            final_status = DiveRunStatus::Timeout;
            revoke_reason = RevokeReason::Timeout;
            break;
        }
        if !policy.lease_alive(&lease) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Timeout;
            break;
        }

        turns += 1;
        emit_state(&mut emit, "thinking", turns, Some(&lease), &active_target_app, None);

        let obs = match pre_obs.take() {
            Some(o) => Ok(o),
            None => {
                let desktop = desktop.clone();
                let target = active_target;
                tokio::task::spawn_blocking(move || desktop.observe(target))
                    .await
                    .unwrap_or_else(|e| Err(DiveError::Internal(format!("observe task failed: {e}"))))
            }
        };
        let obs = match obs {
            Ok(o) => o,
            Err(DiveError::UiaUnavailable(msg)) => {
                final_status = DiveRunStatus::CouldNot;
                verify_reason = Some(format!("Couldn't read this app's controls safely: {msg}"));
                break;
            }
            Err(DiveError::MaosWindowExcluded) => {
                final_status = DiveRunStatus::CouldNot;
                revoke_reason = RevokeReason::ProtectedApp;
                verify_reason = Some("MAOS-owned windows are excluded".into());
                break;
            }
            Err(DiveError::ProtectedApp(app)) => {
                final_status = DiveRunStatus::CouldNot;
                revoke_reason = RevokeReason::ProtectedApp;
                verify_reason = Some(format!("Protected application: {app}"));
                break;
            }
            Err(err) => {
                final_status = DiveRunStatus::CouldNot;
                verify_reason = Some(err.to_string());
                break;
            }
        };

        let ctx = TurnContext {
            task: &req.task,
            target_app: Some(&active_target_app),
            mode: req.mode,
            turn: turns,
            max_turns: cfg.max_turns,
            frame_width: obs.frame_width,
            frame_height: obs.frame_height,
            elements: &obs.elements,
            confirmed: &confirmed_log,
            feedback: &feedback,
            inspect_note: inspect_note.as_deref(),
            prior_steps: &hooks.prior_steps,
        };
        let user_message = build_user_message(&ctx);
        inspect_note = None;

        let turn_out = match vlm
            .complete_turn(TurnInput {
                system_prompt: SYSTEM_PROMPT.to_string(),
                user_message,
                frame_jpeg: obs.frame_jpeg.clone(),
                max_tokens: cfg.max_tokens,
            })
            .await
        {
            Ok(out) => out,
            Err(err) => {
                final_status = DiveRunStatus::CouldNot;
                verify_reason = Some(format!("Model call failed: {err}"));
                break;
            }
        };

        if cancel.load(Ordering::Relaxed) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Stop;
            verify_reason = Some("Stopped by owner".into());
            break;
        }

        let parsed = parse_reply(&turn_out.text, turn_out.truncated);
        if let Some(dropped) = &parsed.dropped_truncated {
            feedback.push(format!("dropped truncated trailing line: {dropped}"));
        }
        for (raw, reason) in &parsed.rejected {
            feedback.push(format!("rejected `{raw}`: {reason}"));
        }

        // Track whether this turn had OS commands and whether every one was refused.
        let mut os_attempted = 0u32;
        let mut os_refused = 0u32;
        let mut done_requested: Option<String> = None;
        let mut current_obs = obs.clone();
        let mut obs_consumed = false;

        emit_state(&mut emit, "working", turns, Some(&lease), &active_target_app, None);

        for cmd in parsed.commands {
            if cancel.load(Ordering::Relaxed) {
                final_status = DiveRunStatus::Stopped;
                revoke_reason = RevokeReason::Stop;
                break 'run;
            }

            // Loop-control verbs never enter Desktop::act.
            match &cmd {
                Command::Wait { ms } => {
                    tokio::time::sleep(Duration::from_millis((*ms).min(250))).await;
                    confirmed_log.push(format!("wait {ms}"));
                    continue;
                }
                Command::Inspect { x, y, w, h } => {
                    inspect_note = Some(format!("inspect requested at ({x},{y},{w},{h})"));
                    confirmed_log.push(format!("inspect {x} {y} {w} {h}"));
                    continue;
                }
                Command::Say { text } => {
                    action_seq += 1;
                    emit(DiveSseEvent::DiveAction(DiveActionEvent {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: "say".into(),
                        human_summary: text.clone(),
                        raw_line: format_raw_redacted(&cmd),
                        target_role: None,
                        target_name: None,
                        gate_verdict: "allow".into(),
                        outcome: "said".into(),
                        settle: "na".into(),
                        typed_len: None,
                        ts: now_rfc3339(),
                    }));
                    continue;
                }
                Command::Ask { question } => {
                    emit_state(
                        &mut emit,
                        "needs_you",
                        turns,
                        Some(&lease),
                        &active_target_app,
                        Some(question.clone()),
                    );
                    final_status = DiveRunStatus::Stopped;
                    verify_reason = Some(question.clone());
                    break 'run;
                }
                Command::Fail { reason } => {
                    model_claim = ModelClaim::Fail;
                    model_summary = Some(reason.clone());
                    final_status = DiveRunStatus::CouldNot;
                    verify_reason = Some(reason.clone());
                    break 'run;
                }
                Command::Done { summary } => {
                    done_requested = Some(summary.clone());
                    break;
                }
                _ => {}
            }

            os_attempted += 1;
            // Single-use obs_id multi-command batching: if an earlier command in this
            // turn already consumed `obs_id`, mint a fresh observation and remap the
            // target element safely by `(role, name)` — zero extra GPU VLM call!
            let cmd = if obs_consumed {
                if cancel.load(Ordering::Relaxed) {
                    final_status = DiveRunStatus::Stopped;
                    revoke_reason = RevokeReason::Stop;
                    break 'run;
                }
                if !policy.lease_alive(&lease) {
                    final_status = DiveRunStatus::Stopped;
                    revoke_reason = RevokeReason::Timeout;
                    break 'run;
                }
                let fresh = {
                    let desktop = desktop.clone();
                    let target = active_target;
                    tokio::task::spawn_blocking(move || desktop.observe(target))
                        .await
                        .unwrap_or_else(|e| {
                            Err(DiveError::Internal(format!("observe task failed: {e}")))
                        })
                };
                match fresh {
                    Ok(fobs) => match remap_command_to_fresh_obs(&cmd, &obs, &fobs) {
                        Some(remapped) => {
                            current_obs = fobs;
                            obs_consumed = false;
                            remapped
                        }
                        None => {
                            feedback.push(format!(
                                "batch paused before `{}`: UI changed; re-observing",
                                format_raw_redacted(&cmd)
                            ));
                            break;
                        }
                    },
                    Err(err) => {
                        feedback.push(format!("batch paused: could not re-observe ({err})"));
                        break;
                    }
                }
            } else {
                cmd
            };
            record_typed_input(&cmd, &mut had_typed_input, &mut typed_inputs);
            let el = cmd.element_id().and_then(|id| current_obs.element(id));
            let key = command_key(&cmd);
            let is_repeat = cmd.is_mutating()
                && recent_mutating
                    .iter()
                    .any(|(t, k)| turns.saturating_sub(*t) < REPEAT_WINDOW_TURNS && k == &key);

            if is_repeat {
                // If the model repeats a `type #N "text"` on a non-password field that
                // already holds that exact value, route straight to the independent verifier
                // instead of burning 3 repeat refusals until `could_not`.
                if let Command::TypeEl { text, .. } = &cmd {
                    if let Some(target_el) = el {
                        if !target_el.is_password
                            && target_el.value_preview.as_deref() == Some(text.as_str())
                        {
                            done_requested = Some(format!(
                                "Field '{}' already contains the requested text",
                                target_el.name
                            ));
                            break;
                        }
                    }
                }
                os_refused += 1;
                let msg = format!(
                    "repeat guard blocked `{}` (already ran — do NOT repeat it; if the task looks complete, reply: done \"summary\")",
                    format_raw_redacted(&cmd)
                );
                feedback.push(msg.clone());
                action_seq += 1;
                let digest = cmd.typed_text_digest();
                if let Some(ref cb) = hooks.on_action_audit {
                    cb(DiveActionAudit {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: cmd.verb_name().into(),
                        mode: req.mode.as_str().into(),
                        target_app: active_target_app.clone(),
                        target_role: el.map(|e| e.role.clone()),
                        target_name: el.map(|e| e.name.clone()),
                        gate_verdict: "deny".into(),
                        outcome: "repeat_refused".into(),
                        settle: "na".into(),
                        typed_len: digest.as_ref().map(|(l, _)| *l),
                        typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                    });
                }
                emit(DiveSseEvent::DiveAction(DiveActionEvent {
                    run_id: req.run_id.clone(),
                    turn: turns,
                    seq: action_seq,
                    verb: cmd.verb_name().into(),
                    human_summary: humanize_command(&cmd, el.map(|e| e.name.as_str())),
                    raw_line: format_raw_redacted(&cmd),
                    target_role: el.map(|e| e.role.clone()),
                    target_name: el.map(|e| e.name.clone()),
                    gate_verdict: "deny".into(),
                    outcome: "repeat_refused".into(),
                    settle: "na".into(),
                    typed_len: digest.map(|(l, _)| l),
                    ts: now_rfc3339(),
                }));
                continue;
            }

            if !policy.lease_alive(&lease) {
                final_status = DiveRunStatus::Stopped;
                revoke_reason = RevokeReason::Timeout;
                break 'run;
            }

            let verdict = policy.assess(&cmd, el, &current_obs);
            let (gate_label, allowed, deny_reason) = match &verdict {
                GateVerdict::Allow => ("allow", true, None),
                GateVerdict::Deny { reason } => ("deny", false, Some(reason.clone())),
                GateVerdict::Confirm { reason } => {
                    emit_state(
                        &mut emit,
                        "needs_you",
                        turns,
                        Some(&lease),
                        &active_target_app,
                        Some(reason.clone()),
                    );
                    let ok = policy.confirm_action(&lease, &cmd, reason).await;
                    emit_state(&mut emit, "working", turns, Some(&lease), &active_target_app, None);
                    ("confirm", ok, if ok { None } else { Some(reason.clone()) })
                }
            };

            if !allowed {
                os_refused += 1;
                feedback.push(format!(
                    "action refused ({})",
                    deny_reason.as_deref().unwrap_or("denied")
                ));
                action_seq += 1;
                let digest = cmd.typed_text_digest();
                if let Some(ref cb) = hooks.on_action_audit {
                    cb(DiveActionAudit {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: cmd.verb_name().into(),
                        mode: req.mode.as_str().into(),
                        target_app: active_target_app.clone(),
                        target_role: el.map(|e| e.role.clone()),
                        target_name: el.map(|e| e.name.clone()),
                        gate_verdict: gate_label.into(),
                        outcome: "denied".into(),
                        settle: "na".into(),
                        typed_len: digest.as_ref().map(|(l, _)| *l),
                        typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                    });
                }
                emit(DiveSseEvent::DiveAction(DiveActionEvent {
                    run_id: req.run_id.clone(),
                    turn: turns,
                    seq: action_seq,
                    verb: cmd.verb_name().into(),
                    human_summary: humanize_command(&cmd, el.map(|e| e.name.as_str())),
                    raw_line: format_raw_redacted(&cmd),
                    target_role: el.map(|e| e.role.clone()),
                    target_name: el.map(|e| e.name.clone()),
                    gate_verdict: gate_label.into(),
                    outcome: "denied".into(),
                    settle: "na".into(),
                    typed_len: digest.map(|(l, _)| l),
                    ts: now_rfc3339(),
                }));
                continue;
            }

            if cancel.load(Ordering::Relaxed) {
                final_status = DiveRunStatus::Stopped;
                revoke_reason = RevokeReason::Stop;
                verify_reason = Some("Stopped by owner".into());
                break 'run;
            }

            let opened_app_name = match &cmd {
                Command::Open {
                    target: OpenTarget::App { name },
                } => Some(name.clone()),
                _ => None,
            };
            let before_hwnds = match (&opened_app_name, &hooks.target_resolver) {
                (Some(app_name), Some(resolver)) => resolver.snapshot_windows(app_name),
                _ => Vec::new(),
            };

            let act_res = {
                let desktop = desktop.clone();
                let obs_id = current_obs.obs_id.clone();
                let cmd_owned = cmd.clone();
                let mode = req.mode;
                obs_consumed = true;
                tokio::task::spawn_blocking(move || desktop.act(&obs_id, &cmd_owned, mode))
                    .await
                    .unwrap_or_else(|e| Err(DiveError::Internal(format!("act task failed: {e}"))))
            };
            let mut settle_label = "na";
            let outcome_label = match act_res {
                Ok(ActOutcome::Applied { .. }) => {
                    if cmd.is_mutating() {
                        recent_mutating.push_back((turns, key));
                        while recent_mutating
                            .front()
                            .is_some_and(|(t, _)| turns.saturating_sub(*t) >= REPEAT_WINDOW_TURNS)
                        {
                            recent_mutating.pop_front();
                        }
                        if opened_app_name.is_some() {
                            // Do not burn ~900ms settling the OLD window when launching a new app.
                            settle_label = "na";
                            last_mutating_unchanged = false;
                        } else {
                            let settled = {
                                let desktop = desktop.clone();
                                let obs_before = current_obs.clone();
                                let timeout = cfg.settle_timeout;
                                tokio::task::spawn_blocking(move || desktop.settle(&obs_before, timeout))
                                    .await
                                    .unwrap_or(Settle::Unchanged { changed_ratio: 0.0 })
                            };
                            match settled {
                                Settle::Changed { .. } => {
                                    settle_label = "changed";
                                    last_mutating_unchanged = false;
                                }
                                Settle::Unchanged { .. } => {
                                    settle_label = "unchanged";
                                    last_mutating_unchanged = true;
                                    feedback.push("no visible change".into());
                                }
                            }
                        }
                    }
                    confirmed_log.push(format_raw_redacted(&cmd));
                    "applied".to_string()
                }
                Ok(ActOutcome::DryRun { .. }) => {
                    if cmd.is_mutating() {
                        recent_mutating.push_back((turns, key));
                        while recent_mutating
                            .front()
                            .is_some_and(|(t, _)| turns.saturating_sub(*t) >= REPEAT_WINDOW_TURNS)
                        {
                            recent_mutating.pop_front();
                        }
                    }
                    confirmed_log.push(format_raw_redacted(&cmd));
                    "dry_run".to_string()
                }
                Ok(ActOutcome::StaleTarget { reason }) => {
                    os_refused += 1;
                    feedback.push(format!("stale target ({reason}); re-observing"));
                    "stale_target".to_string()
                }
                Ok(ActOutcome::OutcomeUnknown { reason, .. }) => {
                    // Never auto-retry side effects on unknown dispatch outcome.
                    final_status = DiveRunStatus::CouldNot;
                    verify_reason = Some(format!("outcome unknown (not retried): {reason}"));
                    action_seq += 1;
                    let digest = cmd.typed_text_digest();
                    if let Some(ref cb) = hooks.on_action_audit {
                        cb(DiveActionAudit {
                            run_id: req.run_id.clone(),
                            turn: turns,
                            seq: action_seq,
                            verb: cmd.verb_name().into(),
                            mode: req.mode.as_str().into(),
                            target_app: active_target_app.clone(),
                            target_role: el.map(|e| e.role.clone()),
                            target_name: el.map(|e| e.name.clone()),
                            gate_verdict: gate_label.into(),
                            outcome: "outcome_unknown".into(),
                            settle: "na".into(),
                            typed_len: digest.as_ref().map(|(l, _)| *l),
                            typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                        });
                    }
                    emit(DiveSseEvent::DiveAction(DiveActionEvent {
                        run_id: req.run_id.clone(),
                        turn: turns,
                        seq: action_seq,
                        verb: cmd.verb_name().into(),
                        human_summary: humanize_command(&cmd, el.map(|e| e.name.as_str())),
                        raw_line: format_raw_redacted(&cmd),
                        target_role: el.map(|e| e.role.clone()),
                        target_name: el.map(|e| e.name.clone()),
                        gate_verdict: gate_label.into(),
                        outcome: "outcome_unknown".into(),
                        settle: "na".into(),
                        typed_len: digest.map(|(l, _)| l),
                        ts: now_rfc3339(),
                    }));
                    break 'run;
                }
                Ok(ActOutcome::Refused { code, reason }) => {
                    os_refused += 1;
                    if code == "no_value_pattern" && el.is_some_and(|e| e.role == "button") {
                        feedback.push(format!(
                            "refused: buttons cannot accept text input — use press #{} instead",
                            el.map(|e| e.id).unwrap_or(0)
                        ));
                    } else {
                        feedback.push(format!("refused: {reason}"));
                    }
                    "refused".to_string()
                }
                Ok(_) => "ok".to_string(),
                Err(DiveError::StaleObservation(reason)) => {
                    os_refused += 1;
                    feedback.push(format!("stale observation ({reason}); re-observing"));
                    "stale_observation".to_string()
                }
                Err(err) => {
                    os_refused += 1;
                    feedback.push(format!("action error: {err}"));
                    "error".to_string()
                }
            };

            let stale_reobserve =
                matches!(outcome_label.as_str(), "stale_target" | "stale_observation");
            action_seq += 1;
            let digest = cmd.typed_text_digest();
            if let Some(ref cb) = hooks.on_action_audit {
                cb(DiveActionAudit {
                    run_id: req.run_id.clone(),
                    turn: turns,
                    seq: action_seq,
                    verb: cmd.verb_name().into(),
                    mode: req.mode.as_str().into(),
                    target_app: active_target_app.clone(),
                    target_role: el.map(|e| e.role.clone()),
                    target_name: el.map(|e| e.name.clone()),
                    gate_verdict: gate_label.into(),
                    outcome: outcome_label.clone(),
                    settle: settle_label.into(),
                    typed_len: digest.as_ref().map(|(l, _)| *l),
                    typed_sha256: digest.as_ref().map(|(_, h)| h.clone()),
                });
            }
            emit(DiveSseEvent::DiveAction(DiveActionEvent {
                run_id: req.run_id.clone(),
                turn: turns,
                seq: action_seq,
                verb: cmd.verb_name().into(),
                human_summary: humanize_command(&cmd, el.map(|e| e.name.as_str())),
                raw_line: format_raw_redacted(&cmd),
                target_role: el.map(|e| e.role.clone()),
                target_name: el.map(|e| e.name.clone()),
                gate_verdict: gate_label.into(),
                outcome: outcome_label.clone(),
                settle: settle_label.into(),
                typed_len: digest.map(|(l, _)| l),
                ts: now_rfc3339(),
            }));

            // Q1: After `open "App"` succeeds in a multi-step run, ask owner
            // confirmation before switching Dive's target lease to the new app.
            if outcome_label == "applied" {
                if let (Some(app_name), Some(resolver)) =
                    (opened_app_name.as_deref(), hooks.target_resolver.as_ref())
                {
                    if let Some((new_target, new_app)) =
                        resolver.resolve_opened_target(app_name, &before_hwnds).await
                    {
                        if new_target.hwnd != active_target.hwnd {
                            let switch_reason = format!("Switch Dive to {new_app}?");
                            emit_state(
                                &mut emit,
                                "needs_you",
                                turns,
                                Some(&lease),
                                &active_target_app,
                                Some(switch_reason.clone()),
                            );
                            let confirmed = policy
                                .confirm_action(&lease, &cmd, &switch_reason)
                                .await;
                            emit_state(
                                &mut emit,
                                "working",
                                turns,
                                Some(&lease),
                                &active_target_app,
                                None,
                            );
                            if confirmed {
                                policy.revoke(&lease, RevokeReason::RunEnd);
                                let new_req = RunRequest {
                                    run_id: req.run_id.clone(),
                                    task: req.task.clone(),
                                    mode: req.mode,
                                    target: new_target,
                                    target_app: new_app.clone(),
                                    source: req.source.clone(),
                                };
                                match policy.grant_run(&new_req).await {
                                    Ok(new_lease) => {
                                        lease = new_lease;
                                        active_target = new_target;
                                        active_target_app = new_app.clone();
                                        recent_mutating.clear();
                                        last_mutating_unchanged = false;
                                        consecutive_refused_turns = 0;
                                        confirmed_log.push(format!(
                                            "switched target to {active_target_app}"
                                        ));
                                        emit_state(
                                            &mut emit,
                                            "working",
                                            turns,
                                            Some(&lease),
                                            &active_target_app,
                                            None,
                                        );
                                        // Re-observe the newly targeted window on the next turn.
                                        break;
                                    }
                                    Err(err) => {
                                        final_status = DiveRunStatus::Stopped;
                                        verify_reason = Some(format!(
                                            "Could not switch Dive to {new_app}: {err:?}"
                                        ));
                                        break 'run;
                                    }
                                }
                            } else {
                                feedback.push(format!(
                                    "owner declined switching Dive to {new_app}; staying on {active_target_app}"
                                ));
                            }
                        }
                    }
                }
            }

            // Break after a stale observation so the next turn re-observes immediately.
            if stale_reobserve {
                break;
            }
        }

        if let Some(summary) = done_requested {
            if req.mode != Mode::DryRun && last_mutating_unchanged {
                feedback.push(
                    "done refused: last action produced no visible change; try another step".into(),
                );
                last_mutating_unchanged = false;
            } else if cancel.load(Ordering::Relaxed) {
                final_status = DiveRunStatus::Stopped;
                revoke_reason = RevokeReason::Stop;
                verify_reason = Some("Stopped by owner".into());
                break 'run;
            } else if req.mode == Mode::DryRun {
                model_claim = ModelClaim::Done;
                model_summary = Some(summary);
                verified = None;
                verify_reason = Some("Dry run preview only — nothing was changed.".into());
                final_status = DiveRunStatus::Done;
                break 'run;
            } else {
                model_claim = ModelClaim::Done;
                model_summary = Some(summary);
                let (v_sys, v_user) = build_verify_prompt_with_uia(&req.task, &obs.elements);
                match vlm
                    .verify_completion(&v_sys, &v_user, &obs.frame_jpeg)
                    .await
                {
                    Ok(v) => {
                        verified = Some(v.complete);
                        verify_reason = Some(v.reason);
                        final_status = if v.complete {
                            DiveRunStatus::Done
                        } else {
                            DiveRunStatus::DoneUnverified
                        };
                    }
                    Err(err) => {
                        verified = None;
                        verify_reason = Some(format!("verification unavailable: {err}"));
                        final_status = DiveRunStatus::DoneUnverified;
                    }
                }
                break 'run;
            }
        }

        if os_attempted > 0 && os_refused == os_attempted {
            consecutive_refused_turns += 1;
            if consecutive_refused_turns >= REFUSED_TURNS_LIMIT {
                final_status = DiveRunStatus::CouldNot;
                verify_reason = Some("every command was refused for 3 consecutive turns".into());
                break 'run;
            }
        } else {
            consecutive_refused_turns = 0;
        }
    }

    policy.revoke(&lease, revoke_reason);
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let model_swaps = vlm.swap_count().saturating_sub(swaps_start);
    emit_state(
        &mut emit,
        final_status.as_str(),
        turns,
        None,
        &active_target_app,
        verify_reason.clone(),
    );
    emit(DiveSseEvent::DiveDone(DiveDoneEvent {
        run_id: req.run_id.clone(),
        status: final_status.as_str().into(),
        model_claim: model_claim.as_str().into(),
        model_summary: model_summary.clone(),
        verified,
        verify_reason: verify_reason.clone(),
        turns,
        elapsed_ms,
        model_swaps,
        ts: now_rfc3339(),
    }));

    DiveRunResult {
        run_id: req.run_id.clone(),
        status: final_status,
        model_claim,
        model_summary,
        verified,
        verify_reason,
        turns,
        elapsed_ms,
        model_swaps,
        tainted: true,
        memory_writes: 0,
        had_typed_input,
        typed_inputs,
        final_target: active_target,
        final_target_app: active_target_app,
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dive::seam::{GateVerdict, Lease, PolicyError, RevokeReason};
    use sovereign_dive::{
        ActOutcome, AxElement, Command, FakeDesktop, Mode, Observation, Settle, Target,
    };
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct ScriptedVlm {
        turns: Mutex<VecDeque<TurnOutput>>,
        seen_systems: Mutex<Vec<String>>,
        verify: VerifyOutput,
        swaps: u32,
    }

    impl ScriptedVlm {
        fn new(turns: Vec<TurnOutput>, verify: VerifyOutput) -> Self {
            Self {
                turns: Mutex::new(turns.into()),
                seen_systems: Mutex::new(Vec::new()),
                verify,
                swaps: 0,
            }
        }
    }

    #[async_trait]
    impl DiveVlm for ScriptedVlm {
        async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput> {
            self.seen_systems.lock().unwrap().push(input.system_prompt);
            Ok(self
                .turns
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(TurnOutput {
                    text: r#"done "finished""#.into(),
                    truncated: false,
                }))
        }

        async fn verify_completion(
            &self,
            _system_prompt: &str,
            _user_message: &str,
            _frame_jpeg: &[u8],
        ) -> DiveResult<VerifyOutput> {
            Ok(self.verify.clone())
        }

        fn swap_count(&self) -> u32 {
            self.swaps
        }
    }

    struct StubPolicy {
        verdict: GateVerdict,
        confirm_ok: bool,
        revoked: Mutex<Vec<RevokeReason>>,
    }

    impl StubPolicy {
        fn allow() -> Self {
            Self {
                verdict: GateVerdict::Allow,
                confirm_ok: true,
                revoked: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DivePolicy for StubPolicy {
        async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
            Ok(Lease {
                lease_id: "lease_1".into(),
                run_id: req.run_id.clone(),
                target: req.target,
                expires_at_ms: u64::MAX,
            })
        }

        fn lease_alive(&self, _lease: &Lease) -> bool {
            true
        }

        fn assess(
            &self,
            _cmd: &Command,
            _target: Option<&AxElement>,
            _obs: &Observation,
        ) -> GateVerdict {
            self.verdict.clone()
        }

        async fn confirm_action(&self, _lease: &Lease, _cmd: &Command, _reason: &str) -> bool {
            self.confirm_ok
        }

        fn revoke(&self, _lease: &Lease, reason: RevokeReason) {
            self.revoked.lock().unwrap().push(reason);
        }
    }

    fn test_req(task: &str, mode: Mode) -> RunRequest {
        RunRequest {
            run_id: "dv_test_1".into(),
            task: task.into(),
            mode,
            target: Target::new(100, 1000, 0x10),
            target_app: "dive_fixture".into(),
            source: "text".into(),
        }
    }

    #[tokio::test]
    async fn byte_identical_system_block_tainted_zero_swaps_and_verified_done() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "Sure!\npress #1\nclick 640 3".into(),
                    truncated: true,
                },
                TurnOutput {
                    text: r#"done "Clicked OK""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "OK clicked".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click the OK button carefully", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy.clone(),
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert_eq!(res.model_claim, ModelClaim::Done);
        assert_eq!(res.verified, Some(true));
        assert!(res.tainted);
        assert_eq!(res.memory_writes, 0);
        assert_eq!(res.model_swaps, 0);
        let systems = vlm.seen_systems.lock().unwrap();
        assert!(systems.len() >= 2);
        assert_eq!(systems[0].as_bytes(), systems[1].as_bytes());
        assert_eq!(*policy.revoked.lock().unwrap(), vec![RevokeReason::RunEnd]);
    }

    #[tokio::test]
    async fn claim_vs_verify_mismatch_reports_done_unverified() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![TurnOutput {
                text: r#"done "All set""#.into(),
                truncated: false,
            }],
            VerifyOutput {
                complete: false,
                reason: "Dialog still open".into(),
            },
        ));
        let res = run_dive(
            &test_req("Close the dialog", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::DoneUnverified);
        assert_eq!(res.model_claim, ModelClaim::Done);
        assert_eq!(res.verified, Some(false));
    }

    #[tokio::test]
    async fn no_op_done_refused_and_repeat_guard_blocks_duplicate_mutation() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        desktop.push_settle(Settle::Unchanged { changed_ratio: 0.0 });
        desktop.push_settle(Settle::Changed { changed_ratio: 0.1 });
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1\ndone \"Clicked OK\"".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #1\npress #2".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: r#"done "Done now""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "verified".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click OK then Cancel", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert!(res.turns >= 2, "no-op done must be refused on turn 1");
        assert_eq!(res.status, DiveRunStatus::Done);
        let press_1_count = desktop
            .recorded_acts()
            .into_iter()
            .filter(|r| matches!(r.command, Command::Press { target_el: 1 }))
            .count();
        assert_eq!(press_1_count, 1);
    }

    #[tokio::test]
    async fn three_consecutive_all_refused_turns_end_as_could_not() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy {
            verdict: GateVerdict::Deny {
                reason: "blocked by policy".into(),
            },
            confirm_ok: false,
            revoked: Mutex::new(Vec::new()),
        });
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #2".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #3".into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: false,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("Do something blocked", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::CouldNot);
        assert_eq!(res.turns, 3);
    }

    #[tokio::test]
    async fn instant_command_skips_vlm_and_goes_through_gate() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![],
            VerifyOutput {
                complete: true,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("scroll down", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert!(vlm.seen_systems.lock().unwrap().is_empty());
        assert_eq!(desktop.recorded_acts().len(), 1);
    }

    #[tokio::test]
    async fn typed_text_never_appears_in_dive_action_events() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: r#"type #5 "TOP_SECRET_VALUE_42""#.into(),
                    truncated: false,
                },
                TurnOutput {
                    text: r#"done "Typed note""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "done".into(),
            },
        ));
        let res = run_dive(
            &test_req("Type the secret into Notes", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        let serialized = serde_json::to_string(&res.events).unwrap();
        assert!(!serialized.contains("TOP_SECRET_VALUE_42"));
        assert!(res.had_typed_input);
        assert_eq!(res.typed_inputs, vec!["TOP_SECRET_VALUE_42".to_string()]);
        assert!(res.events.iter().any(|e| matches!(
            e,
            DiveSseEvent::DiveAction(a) if a.typed_len == Some("TOP_SECRET_VALUE_42".len())
        )));
    }

    #[tokio::test]
    async fn stale_target_reobserves_next_turn_and_outcome_unknown_never_retries() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        desktop.push_outcome(Ok(ActOutcome::StaleTarget {
            reason: "element moved".into(),
        }));
        desktop.push_outcome(Ok(ActOutcome::OutcomeUnknown {
            released_keys: vec!["ctrl".into()],
            reason: "partial send".into(),
        }));
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #2".into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: false,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click OK then Cancel with stale then unknown", Mode::Drive),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::CouldNot);
        assert_eq!(desktop.observe_calls(), 2);
        assert_eq!(desktop.recorded_acts().len(), 2);
    }

    struct StubResolver {
        resolved: Option<(Target, String)>,
    }

    #[async_trait]
    impl TargetResolver for StubResolver {
        fn snapshot_windows(&self, _app_name: &str) -> Vec<usize> {
            vec![0x10]
        }

        async fn resolve_opened_target(
            &self,
            _app_name: &str,
            _before_hwnds: &[usize],
        ) -> Option<(Target, String)> {
            self.resolved.clone()
        }
    }

    struct RecordingPolicy {
        confirm_ok: bool,
        grants: Mutex<Vec<Target>>,
        confirms: Mutex<Vec<String>>,
        revoked: Mutex<Vec<(String, RevokeReason)>>,
    }

    impl RecordingPolicy {
        fn new(confirm_ok: bool) -> Self {
            Self {
                confirm_ok,
                grants: Mutex::new(Vec::new()),
                confirms: Mutex::new(Vec::new()),
                revoked: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DivePolicy for RecordingPolicy {
        async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
            let mut g = self.grants.lock().unwrap();
            g.push(req.target);
            Ok(Lease {
                lease_id: format!("lease_{}", g.len()),
                run_id: req.run_id.clone(),
                target: req.target,
                expires_at_ms: u64::MAX,
            })
        }

        fn lease_alive(&self, _lease: &Lease) -> bool {
            true
        }

        fn assess(
            &self,
            _cmd: &Command,
            _target: Option<&AxElement>,
            _obs: &Observation,
        ) -> GateVerdict {
            GateVerdict::Allow
        }

        async fn confirm_action(&self, _lease: &Lease, _cmd: &Command, reason: &str) -> bool {
            self.confirms.lock().unwrap().push(reason.to_owned());
            self.confirm_ok
        }

        fn revoke(&self, lease: &Lease, reason: RevokeReason) {
            self.revoked.lock().unwrap().push((lease.lease_id.clone(), reason));
        }
    }

    struct UserCapturingVlm {
        turns: Mutex<VecDeque<TurnOutput>>,
        seen_users: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl DiveVlm for UserCapturingVlm {
        async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput> {
            self.seen_users.lock().unwrap().push(input.user_message);
            Ok(self
                .turns
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(TurnOutput {
                    text: r#"done "done""#.into(),
                    truncated: false,
                }))
        }

        async fn verify_completion(
            &self,
            _system_prompt: &str,
            _user_message: &str,
            _frame_jpeg: &[u8],
        ) -> DiveResult<VerifyOutput> {
            Ok(VerifyOutput {
                complete: true,
                reason: "ok".into(),
            })
        }
    }

    #[tokio::test]
    async fn open_app_retargets_only_after_owner_confirms_and_regrants_lease() {
        let new_target = Target::new(200, 2000, 0x20);
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(RecordingPolicy::new(true));
        let vlm = Arc::new(UserCapturingVlm {
            turns: Mutex::new(
                vec![
                    TurnOutput {
                        text: r#"open "file manager""#.into(),
                        truncated: false,
                    },
                    TurnOutput {
                        text: r#"done "Switched and completed""#.into(),
                        truncated: false,
                    },
                ]
                .into(),
            ),
            seen_users: Mutex::new(Vec::new()),
        });
        let action_audits = Arc::new(Mutex::new(Vec::new()));
        let audits_cb = action_audits.clone();
        let hooks = DiveLoopHooks {
            on_action_audit: Some(Arc::new(move |rec| {
                audits_cb.lock().unwrap().push(rec);
            })),
            on_instant_audit: None,
            target_resolver: Some(Arc::new(StubResolver {
                resolved: Some((new_target, "explorer.exe".into())),
            })),
            ..Default::default()
        };
        let res = run_dive_with_hooks(
            &test_req("Open file manager and create a new folder", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy.clone(),
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            hooks,
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert_eq!(
            *policy.confirms.lock().unwrap(),
            vec!["Switch Dive to explorer.exe?".to_string()]
        );
        assert_eq!(
            *policy.grants.lock().unwrap(),
            vec![Target::new(100, 1000, 0x10), new_target]
        );
        assert_eq!(
            *policy.revoked.lock().unwrap(),
            vec![
                ("lease_1".into(), RevokeReason::RunEnd),
                ("lease_2".into(), RevokeReason::RunEnd),
            ]
        );
        let users = vlm.seen_users.lock().unwrap();
        assert_eq!(users.len(), 2);
        assert!(users[0].contains("Target app: dive_fixture"));
        assert!(users[1].contains("Target app: explorer.exe"));
        assert_eq!(action_audits.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn open_app_switch_denied_stays_on_original_target_and_lease() {
        let new_target = Target::new(200, 2000, 0x20);
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(RecordingPolicy::new(false));
        let vlm = Arc::new(UserCapturingVlm {
            turns: Mutex::new(
                vec![
                    TurnOutput {
                        text: r#"open "file manager""#.into(),
                        truncated: false,
                    },
                    TurnOutput {
                        text: r#"done "Stayed on original""#.into(),
                        truncated: false,
                    },
                ]
                .into(),
            ),
            seen_users: Mutex::new(Vec::new()),
        });
        let hooks = DiveLoopHooks {
            on_action_audit: None,
            on_instant_audit: None,
            target_resolver: Some(Arc::new(StubResolver {
                resolved: Some((new_target, "explorer.exe".into())),
            })),
            ..Default::default()
        };
        let res = run_dive_with_hooks(
            &test_req("Open file manager and create a new folder", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy.clone(),
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            hooks,
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert_eq!(policy.grants.lock().unwrap().len(), 1);
        let users = vlm.seen_users.lock().unwrap();
        assert!(users[1].contains("Target app: dive_fixture"));
        assert!(users[1].contains("owner declined switching Dive to explorer.exe"));
    }

    #[tokio::test]
    async fn instant_command_emits_instant_and_action_audits() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![],
            VerifyOutput {
                complete: true,
                reason: "n/a".into(),
            },
        ));
        let instants = Arc::new(Mutex::new(Vec::new()));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let inst_cb = instants.clone();
        let act_cb = actions.clone();
        let hooks = DiveLoopHooks {
            on_action_audit: Some(Arc::new(move |rec| act_cb.lock().unwrap().push(rec))),
            on_instant_audit: Some(Arc::new(move |rec| inst_cb.lock().unwrap().push(rec))),
            target_resolver: None,
            ..Default::default()
        };
        let res = run_dive_with_hooks(
            &test_req("scroll down", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            hooks,
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        let inst = instants.lock().unwrap();
        assert_eq!(inst.len(), 1);
        assert_eq!(inst[0].verb, "scroll");
        assert_eq!(inst[0].outcome, "applied");
        assert_eq!(actions.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn multi_command_batch_reobserves_fresh_obs_id_without_extra_vlm_call() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(UserCapturingVlm {
            turns: Mutex::new(
                vec![
                    TurnOutput {
                        text: "press #1\npress #2\ndone \"Pressed both\"".into(),
                        truncated: false,
                    },
                ]
                .into(),
            ),
            seen_users: Mutex::new(Vec::new()),
        });
        let res = run_dive_with_hooks(
            &test_req("Click OK then Cancel in sequence", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            DiveLoopHooks {
                prior_steps: vec!["Opened fixture".into()],
                ..Default::default()
            },
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert_eq!(res.turns, 1, "both presses must finish in ONE VLM turn");
        assert_eq!(vlm.seen_users.lock().unwrap().len(), 1);
        assert_eq!(desktop.recorded_acts().len(), 2);
        // Initial pre-observe + fresh observe for command #2 = 2 observations total.
        assert_eq!(desktop.observe_calls(), 2);
    }

    #[tokio::test]
    async fn instant_read_and_element_press_bypass_vlm_and_audit() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![],
            VerifyOutput {
                complete: true,
                reason: "n/a".into(),
            },
        ));
        let instants = Arc::new(Mutex::new(Vec::new()));
        let inst_cb = instants.clone();
        let res_press = run_dive_with_hooks(
            &test_req("Click OK", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy.clone(),
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            DiveLoopHooks {
                on_instant_audit: Some(Arc::new(move |rec| inst_cb.lock().unwrap().push(rec))),
                ..Default::default()
            },
            |_| {},
        )
        .await;
        assert_eq!(res_press.status, DiveRunStatus::Done);
        assert!(vlm.seen_systems.lock().unwrap().is_empty());
        assert_eq!(desktop.recorded_acts().len(), 1);
        assert_eq!(instants.lock().unwrap()[0].verb, "press");
    }

    #[tokio::test]
    async fn instant_open_app_updates_final_target_without_settling_old_window() {
        let new_target = Target::new(300, 3000, 0x30);
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![],
            VerifyOutput {
                complete: true,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive_with_hooks(
            &test_req("open calculator", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            DiveLoopHooks {
                target_resolver: Some(Arc::new(StubResolver {
                    resolved: Some((new_target, "CalculatorApp.exe".into())),
                })),
                ..Default::default()
            },
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert!(vlm.seen_systems.lock().unwrap().is_empty());
        assert_eq!(res.final_target, new_target);
        assert_eq!(res.final_target_app, "CalculatorApp.exe");
        assert!(res
            .events
            .iter()
            .any(|e| matches!(e, DiveSseEvent::DiveAction(a) if a.verb == "open" && a.settle == "na")));
    }

    #[test]
    fn remap_command_to_fresh_obs_refuses_missing_password_or_dialog_elements() {
        let base = FakeDesktop::default_fixture().observe(Target::new(1, 1, 1)).unwrap();
        let mut fresh = base.clone();
        // Move OK from id 1 to id 99 -> remaps cleanly.
        fresh.elements[0].id = 99;
        assert_eq!(
            remap_command_to_fresh_obs(&Command::Press { target_el: 1 }, &base, &fresh),
            Some(Command::Press { target_el: 99 })
        );
        // If the element becomes a password field -> refuse batch.
        fresh.elements[0].is_password = true;
        assert_eq!(
            remap_command_to_fresh_obs(&Command::Press { target_el: 1 }, &base, &fresh),
            None
        );
        // If the element jumps into a new dialog -> refuse batch.
        fresh.elements[0].is_password = false;
        fresh.elements[0].in_dialog = true;
        assert_eq!(
            remap_command_to_fresh_obs(&Command::Press { target_el: 1 }, &base, &fresh),
            None
        );
    }
}
