//! Dive execution loop implementing every PLAN §3.3 rule against the frozen
//! [`Desktop`] and [`DivePolicy`] seams.

use crate::dive::events::{
    DiveActionEvent, DiveConfirmEvent, DiveDoneEvent, DiveSseEvent, DiveStateEvent,
};
use crate::dive::grammar::parse_reply;
use crate::dive::instant::match_instant;
use crate::dive::prompt::{
    build_user_message, build_verify_prompt_with_uia, TurnContext, SYSTEM_PROMPT,
};
use crate::dive::seam::{DivePolicy, GateVerdict, Lease, PolicyError, RevokeReason, RunRequest};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sovereign_dive::{ActOutcome, Command, Desktop, DiveError, DiveResult, Mode, Settle};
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
            max_turns: 8,
            max_seconds: 180,
            max_tokens: 300,
            confirm_timeout_secs: 15,
            settle_timeout: Duration::from_millis(1200),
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
    pub events: Vec<DiveSseEvent>,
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

/// Run one Dive task against the frozen `Desktop` and `DivePolicy` boundaries.
/// Enforces every PLAN §3.3 rule: tainted runs never write memory, system block
/// is byte-identical across turns, `obs_id` consumed per act, repeat guard,
/// 3 refused turns -> `stuck`, no-op `done` refused, claim vs verify recorded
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
    let start = Instant::now();
    let swaps_start = vlm.swap_count();
    let mut events = Vec::new();
    let mut emit = |evt: DiveSseEvent| {
        on_event(evt.clone());
        events.push(evt);
    };

    let emit_state = |emit: &mut dyn FnMut(DiveSseEvent),
                      state: &str,
                      turn: u32,
                      lease: Option<&Lease>,
                      reason: Option<String>| {
        emit(DiveSseEvent::DiveState(DiveStateEvent {
            run_id: Some(req.run_id.clone()),
            state: state.to_string(),
            mode: req.mode.as_str().to_string(),
            target_app: Some(req.target_app.clone()),
            turn,
            max_turns: cfg.max_turns,
            lease_expires_at: lease.map(lease_rfc3339),
            reason,
            ts: now_rfc3339(),
        }));
    };

    let lease = match policy.grant_run(req).await {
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
            emit_state(&mut emit, status.as_str(), 0, None, Some(reason.clone()));
            emit(DiveSseEvent::DiveDone(DiveDoneEvent {
                run_id: req.run_id.clone(),
                status: status.as_str().to_string(),
                model_claim: ModelClaim::None.as_str().to_string(),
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

    // Instant-command fast path (zero LLM call, still gated & audited).
    if let Some(instant_cmd) = match_instant(&req.task) {
        turns = 1;
        emit_state(&mut emit, "working", turns, Some(&lease), None);
        if !policy.lease_alive(&lease) {
            final_status = DiveRunStatus::Stopped;
            revoke_reason = RevokeReason::Timeout;
        } else if let Ok(obs) = desktop.observe(req.target) {
            let verdict = policy.assess(&instant_cmd, None, &obs);
            let allowed = match &verdict {
                GateVerdict::Allow => true,
                GateVerdict::Confirm { reason } => {
                    action_seq += 1;
                    emit(DiveSseEvent::DiveConfirm(DiveConfirmEvent {
                        run_id: req.run_id.clone(),
                        approval_id: format!("apr_{}", uuid::Uuid::new_v4().simple()),
                        scope: "action".into(),
                        verb: Some(instant_cmd.verb_name().into()),
                        summary: humanize_command(&instant_cmd, None),
                        target_app: req.target_app.clone(),
                        target_name: None,
                        reason: reason.clone(),
                        risk_tier: "confirm_only".into(),
                        countdown_s: cfg.confirm_timeout_secs,
                        allow_always: false,
                        expires_at: (Utc::now()
                            + chrono::Duration::seconds(cfg.confirm_timeout_secs as i64))
                        .to_rfc3339(),
                        ts: now_rfc3339(),
                    }));
                    policy.confirm_action(&lease, &instant_cmd, reason).await
                }
                GateVerdict::Deny { .. } => false,
            };
            let (gate_label, outcome_str, settle_str) = if !allowed {
                final_status = DiveRunStatus::Stopped;
                (
                    match verdict {
                        GateVerdict::Deny { .. } => "deny",
                        _ => "confirm",
                    },
                    "denied".to_string(),
                    "na",
                )
            } else {
                match desktop.act(&obs.obs_id, &instant_cmd, req.mode) {
                    Ok(ActOutcome::Applied { .. }) | Ok(ActOutcome::DryRun { .. }) => {
                        final_status = DiveRunStatus::Done;
                        model_claim = ModelClaim::Done;
                        model_summary = Some(humanize_command(&instant_cmd, None));
                        let settle = if req.mode == Mode::DryRun {
                            "na"
                        } else if desktop.settle(&obs, cfg.settle_timeout).is_changed() {
                            "changed"
                        } else {
                            "unchanged"
                        };
                        ("allow", "applied".to_string(), settle)
                    }
                    Ok(other) => {
                        final_status = DiveRunStatus::CouldNot;
                        ("allow", format!("{other:?}"), "na")
                    }
                    Err(err) => {
                        final_status = DiveRunStatus::CouldNot;
                        ("allow", err.to_string(), "na")
                    }
                }
            };
            action_seq += 1;
            emit(DiveSseEvent::DiveAction(DiveActionEvent {
                run_id: req.run_id.clone(),
                turn: turns,
                seq: action_seq,
                verb: instant_cmd.verb_name().into(),
                human_summary: humanize_command(&instant_cmd, None),
                raw_line: format_raw_redacted(&instant_cmd),
                target_role: None,
                target_name: None,
                gate_verdict: gate_label.into(),
                outcome: outcome_str,
                settle: settle_str.into(),
                typed_len: instant_cmd.typed_text_digest().map(|(l, _)| l),
                ts: now_rfc3339(),
            }));
        } else {
            final_status = DiveRunStatus::CouldNot;
            verify_reason = Some("Could not observe target window".into());
        }
        policy.revoke(&lease, revoke_reason);
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let model_swaps = vlm.swap_count().saturating_sub(swaps_start);
        emit(DiveSseEvent::DiveDone(DiveDoneEvent {
            run_id: req.run_id.clone(),
            status: final_status.as_str().into(),
            model_claim: model_claim.as_str().into(),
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
        emit_state(&mut emit, "thinking", turns, Some(&lease), None);

        let obs = match desktop.observe(req.target) {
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
            mode: req.mode,
            turn: turns,
            max_turns: cfg.max_turns,
            frame_width: obs.frame_width,
            frame_height: obs.frame_height,
            elements: &obs.elements,
            confirmed: &confirmed_log,
            feedback: &feedback,
            inspect_note: inspect_note.as_deref(),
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

        emit_state(&mut emit, "working", turns, Some(&lease), None);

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
            let el = cmd.element_id().and_then(|id| obs.element(id));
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
                    typed_len: cmd.typed_text_digest().map(|(l, _)| l),
                    ts: now_rfc3339(),
                }));
                continue;
            }

            if !policy.lease_alive(&lease) {
                final_status = DiveRunStatus::Stopped;
                revoke_reason = RevokeReason::Timeout;
                break 'run;
            }

            let verdict = policy.assess(&cmd, el, &obs);
            let (gate_label, allowed, deny_reason) = match &verdict {
                GateVerdict::Allow => ("allow", true, None),
                GateVerdict::Deny { reason } => ("deny", false, Some(reason.clone())),
                GateVerdict::Confirm { reason } => {
                    emit_state(
                        &mut emit,
                        "needs_you",
                        turns,
                        Some(&lease),
                        Some(reason.clone()),
                    );
                    emit(DiveSseEvent::DiveConfirm(DiveConfirmEvent {
                        run_id: req.run_id.clone(),
                        approval_id: format!("apr_{}", uuid::Uuid::new_v4().simple()),
                        scope: "action".into(),
                        verb: Some(cmd.verb_name().into()),
                        summary: humanize_command(&cmd, el.map(|e| e.name.as_str())),
                        target_app: req.target_app.clone(),
                        target_name: el.map(|e| e.name.clone()),
                        reason: reason.clone(),
                        risk_tier: "confirm_only".into(),
                        countdown_s: cfg.confirm_timeout_secs,
                        allow_always: false,
                        expires_at: (Utc::now()
                            + chrono::Duration::seconds(cfg.confirm_timeout_secs as i64))
                        .to_rfc3339(),
                        ts: now_rfc3339(),
                    }));
                    let ok = policy.confirm_action(&lease, &cmd, reason).await;
                    emit_state(&mut emit, "working", turns, Some(&lease), None);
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
                    typed_len: cmd.typed_text_digest().map(|(l, _)| l),
                    ts: now_rfc3339(),
                }));
                continue;
            }

            let act_res = desktop.act(&obs.obs_id, &cmd, req.mode);
            let mut settle_label = "na";
            let outcome_label = match act_res {
                Ok(ActOutcome::Applied { .. }) | Ok(ActOutcome::DryRun { .. }) => {
                    if cmd.is_mutating() {
                        recent_mutating.push_back((turns, key));
                        while recent_mutating
                            .front()
                            .is_some_and(|(t, _)| turns.saturating_sub(*t) >= REPEAT_WINDOW_TURNS)
                        {
                            recent_mutating.pop_front();
                        }
                        if req.mode != Mode::DryRun {
                            match desktop.settle(&obs, cfg.settle_timeout) {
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
                        typed_len: cmd.typed_text_digest().map(|(l, _)| l),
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
                outcome: outcome_label,
                settle: settle_label.into(),
                typed_len: cmd.typed_text_digest().map(|(l, _)| l),
                ts: now_rfc3339(),
            }));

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
        verify_reason.clone(),
    );
    emit(DiveSseEvent::DiveDone(DiveDoneEvent {
        run_id: req.run_id.clone(),
        status: final_status.as_str().into(),
        model_claim: model_claim.as_str().into(),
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
}
