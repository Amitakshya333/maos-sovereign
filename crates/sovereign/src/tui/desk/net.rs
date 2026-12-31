//! Background network runner for the MAOS desk TUI.
//!
//! Every daemon call runs in a spawned task bounded by a 6-permit semaphore;
//! the UI event loop never awaits the network.

use super::dive;
use super::msg::{CoreFx, CoreMsg, Decision, FastPollData, Fx, Msg, SlowPollData, Tone};
use super::rooms;
use super::rows::{FileRow, InboxRow, Mate, ModelRow, RoutineRow, RunRow, ThreadRow};
use crate::daemon_client::core::ApprovalDecisionRequest;
use crate::daemon_client::ring::InboxResolveRequest;
use crate::daemon_client::DaemonClient;
use crate::terminal_prefs::TerminalPrefs;
use crate::tui::shell::approval_card::{ApprovalTier, BoundApprovalCard, ResolvedApprovalAction};
use crate::tui::shell::state::StatusSnapshot;
use crate::tui::shell::theme::ThemeId;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct Ctx {
    pub client: DaemonClient,
    pub tx: UnboundedSender<Msg>,
    pub prefs_path: PathBuf,
    pub gate: Arc<Semaphore>,
}

impl Ctx {
    pub fn new(client: DaemonClient, tx: UnboundedSender<Msg>, prefs_path: PathBuf) -> Self {
        Self {
            client,
            tx,
            prefs_path,
            gate: Arc::new(Semaphore::new(6)),
        }
    }
}

pub fn run(fx: Fx, ctx: &Ctx) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        match fx {
            Fx::Core(core_fx) => run_core(core_fx, &ctx).await,
            Fx::Team(f) => rooms::team::run(f, ctx).await,
            Fx::Code(f) => rooms::code::run(f, ctx).await,
            Fx::Inbox(f) => rooms::inbox::run(f, ctx).await,
            Fx::Library(f) => rooms::library::run(f, ctx).await,
            Fx::Routines(f) => rooms::routines::run(f, ctx).await,
            Fx::System(f) => rooms::system::run(f, ctx).await,
            Fx::Dive(f) => dive::run(f, ctx).await,
        }
    });
}

fn prefs_theme_str(theme_id: ThemeId) -> &'static str {
    match theme_id {
        ThemeId::Dark => "obsidian",
        ThemeId::Light => "light",
        ThemeId::HighContrast => "high_contrast",
    }
}

/// Refetch pending approvals before allowing, checking existence, policy violations,
/// and email draft SHA-256 (S6). Always submits through `decide_approval`.
pub(crate) async fn submit_decision(
    client: &DaemonClient,
    action: &ResolvedApprovalAction,
    edits: Option<&serde_json::Value>,
    exclude_ops: &[u32],
) -> Result<(), String> {
    if action.allow {
        let latest = client
            .fetch_approvals()
            .await
            .map_err(|err| format!("Could not check the approval before sending: {err}"))?;
        let Some(fresh_req) = latest.iter().find(|r| r.id == action.approval_id) else {
            return Err("That request is no longer waiting.".to_owned());
        };
        let fresh_card = BoundApprovalCard::from_request(fresh_req);
        if !fresh_card.policy_violations.is_empty() {
            return Err("Blocked by policy. Nothing was sent.".to_owned());
        }
        let is_strict_email = fresh_card.tier == ApprovalTier::Strict || fresh_card.is_email_send;
        if is_strict_email && action.draft_sha256.as_deref() != fresh_card.draft_sha256.as_deref() {
            return Err("The draft changed. Read it again, then type /send.".to_owned());
        }
    }
    let req = ApprovalDecisionRequest {
        allow: action.allow,
        edits: if action.allow { edits.cloned() } else { None },
        exclude_ops: if action.allow {
            exclude_ops.to_vec()
        } else {
            Vec::new()
        },
    };
    client
        .decide_approval(&action.approval_id, &req)
        .await
        .map(|_| ())
        .map_err(|err| format!("Decision failed: {err}"))
}

async fn run_core(fx: CoreFx, ctx: &Ctx) {
    match fx {
        CoreFx::Refresh => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let msg = poll_fast(&ctx.client).await;
            let _ = ctx.tx.send(Msg::Core(CoreMsg::Fast(Box::new(msg))));
        }
        CoreFx::RefreshSlow => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let msg = poll_slow(&ctx.client).await;
            let _ = ctx.tx.send(Msg::Core(CoreMsg::Slow(Box::new(msg))));
        }
        CoreFx::Decide(decision) => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match decision {
                Decision::Approval {
                    action,
                    edits,
                    exclude_ops,
                    ..
                } => {
                    let result = submit_decision(
                        &ctx.client,
                        &action,
                        edits.as_ref(),
                        &exclude_ops,
                    )
                    .await;
                    let _ = ctx.tx.send(Msg::Core(CoreMsg::DecisionFinished {
                        id: action.approval_id,
                        allow: action.allow,
                        result,
                    }));
                }
                Decision::DismissMessage { item_id } => {
                    let req = InboxResolveRequest {
                        action: "dismiss".to_owned(),
                        answer: None,
                        edits: None,
                    };
                    let result = ctx
                        .client
                        .resolve_inbox_item(&item_id, &req)
                        .await
                        .map(|_| ())
                        .map_err(|err| format!("Could not clear that item: {err}"));
                    let _ = ctx.tx.send(Msg::Core(CoreMsg::DecisionFinished {
                        id: item_id,
                        allow: false,
                        result,
                    }));
                }
            }
        }
        CoreFx::SaveTheme(theme_id) => {
            let path = ctx.prefs_path.clone();
            let val = prefs_theme_str(theme_id).to_owned();
            if let Err(err) = TerminalPrefs::update_field_atomic(&path, "theme", &val) {
                let _ = ctx.tx.send(Msg::Toast(
                    Tone::Warn,
                    format!("Theme changed; could not save prefs: {err}"),
                ));
            }
        }
        CoreFx::SavePref(key, val) => {
            let path = ctx.prefs_path.clone();
            if let Err(err) = TerminalPrefs::update_field_atomic(&path, key, &val) {
                let _ = ctx.tx.send(Msg::Toast(
                    Tone::Warn,
                    format!("Could not save {key}: {err}"),
                ));
            }
        }
        CoreFx::Undo => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_list_undo().await {
                Ok(mut journals) => {
                    if journals.is_empty() {
                        let _ = ctx.tx.send(Msg::Toast(
                            Tone::Info,
                            "There is nothing to undo.".to_owned(),
                        ));
                        return;
                    }
                    journals.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                    let Some(latest) = journals.first() else {
                        return;
                    };
                    match ctx.client.ring_undo(&latest.journal_id).await {
                        Ok(res) => {
                            if res.failed.is_empty() {
                                let _ = ctx.tx.send(Msg::Toast(
                                    Tone::Ok,
                                    format!("Undone. {} changes went back.", res.undone),
                                ));
                            } else {
                                let _ = ctx.tx.send(Msg::Toast(
                                    Tone::Warn,
                                    format!(
                                        "{} changes could not be undone. Look in System, Activity.",
                                        res.failed.len()
                                    ),
                                ));
                            }
                        }
                        Err(err) => {
                            let _ = ctx
                                .tx
                                .send(Msg::Toast(Tone::Warn, format!("Undo failed: {err}")));
                        }
                    }
                }
                Err(err) => {
                    let _ = ctx
                        .tx
                        .send(Msg::Toast(Tone::Warn, format!("Undo failed: {err}")));
                }
            }
        }
        CoreFx::CancelRun(run_id) => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.ring_cancel_run(&run_id).await {
                Ok(_) => {
                    let _ = ctx.tx.send(Msg::Toast(
                        Tone::Warn,
                        "Stopping the current work.".to_owned(),
                    ));
                }
                Err(err) => {
                    let _ = ctx
                        .tx
                        .send(Msg::Toast(Tone::Warn, format!("Could not stop: {err}")));
                }
            }
        }
        CoreFx::CheckAudit => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.verify_audit().await {
                Ok(report) => {
                    let _ = ctx.tx.send(Msg::Core(CoreMsg::AuditChecked {
                        ok: report.ok,
                        events: report.checked_events,
                        err: report.error,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(Msg::Core(CoreMsg::AuditChecked {
                        ok: false,
                        events: 0,
                        err: Some(format!("Audit check failed: {err}")),
                    }));
                }
            }
        }
        CoreFx::Bell => {
            let _ = std::io::stdout().write_all(b"\x07");
            let _ = std::io::stdout().flush();
        }
    }
}

pub async fn poll_fast(client: &DaemonClient) -> FastPollData {
    let mut errs = Vec::new();
    let health = client.fetch_health().await;
    let (health_ok, health_err, health_meta) = match health {
        Ok(h) => (true, None, Some(h)),
        Err(err) => {
            let msg = err.message.clone();
            errs.push(msg.clone());
            (false, Some(msg), None)
        }
    };

    let (status, net) = match client.fetch_status().await {
        Ok(st) => {
            let mut snap = StatusSnapshot::from_daemon_status(&st);
            if let Some(ref h) = health_meta {
                snap.instance_id = h.instance_id.clone();
                snap.version = Some(h.version.clone());
                snap.daemon_mode = Some(h.mode.clone());
            }
            (Some(snap), Some(st.net_status))
        }
        Err(err) => {
            errs.push(err.message);
            (None, None)
        }
    };

    let approvals = match client.fetch_approvals().await {
        Ok(a) => Some(a),
        Err(err) => {
            errs.push(err.message);
            None
        }
    };

    let inbox_items = match client.list_inbox(None, 100).await {
        Ok(val) => Some(
            val.get("items")
                .and_then(serde_json::Value::as_array)
                .map(|arr| arr.iter().filter_map(InboxRow::from_json).collect())
                .unwrap_or_default(),
        ),
        Err(err) => {
            errs.push(err.message);
            None
        }
    };

    let runs = match client.ring_list_runs(50, None).await {
        Ok(arr) => Some(arr.iter().filter_map(RunRow::from_json).collect()),
        Err(err) => {
            if !err.is_ring_disabled() {
                errs.push(err.message);
            }
            None
        }
    };

    FastPollData {
        health_ok,
        health_err,
        status,
        net,
        approvals,
        inbox_items,
        runs,
        err: if errs.is_empty() {
            None
        } else {
            Some(errs.join("; "))
        },
    }
}

pub async fn poll_slow(client: &DaemonClient) -> SlowPollData {
    let mut errs = Vec::new();

    let ring_on = match client.ring_config().await {
        Ok(Some(_)) => Some(true),
        Ok(None) => Some(false),
        Err(err) => {
            errs.push(err.message);
            None
        }
    };

    let bots = match client.fetch_bots().await {
        Ok(list) => Some(list.iter().map(Mate::from_bot_public).collect()),
        Err(err) => {
            errs.push(err.message);
            None
        }
    };

    let (models, resident_model) = match client.fetch_models().await {
        Ok(info) => (Some(ModelRow::from_models_info(&info)), info.model_resident),
        Err(err) => {
            errs.push(err.message);
            (None, None)
        }
    };

    let dive_enabled = match client.dive_status().await {
        Ok(st) => Some(st.enabled),
        Err(err) => {
            errs.push(err.message);
            None
        }
    };

    let (threads, routines, files) = if ring_on == Some(false) {
        (Some(Vec::new()), Some(Vec::new()), Some(Vec::new()))
    } else {
        let threads = match client.ring_list_threads(100, None, None).await {
            Ok(arr) => Some(arr.iter().filter_map(ThreadRow::from_json).collect()),
            Err(err) => {
                if !err.is_ring_disabled() {
                    errs.push(err.message);
                }
                None
            }
        };
        let routines = match client.list_routines(None).await {
            Ok(arr) => Some(arr.iter().filter_map(RoutineRow::from_json).collect()),
            Err(err) => {
                if !err.is_ring_disabled() {
                    errs.push(err.message);
                }
                None
            }
        };
        let files = match client.ring_list_files(Some(200), None).await {
            Ok(resp) => Some(resp.files.iter().filter_map(FileRow::from_json).collect()),
            Err(err) => {
                if !err.is_ring_disabled() {
                    errs.push(err.message);
                }
                None
            }
        };
        (threads, routines, files)
    };

    SlowPollData {
        ring_on,
        dive_enabled,
        bots,
        threads,
        routines,
        models,
        resident_model,
        files,
        err: if errs.is_empty() {
            None
        } else {
            Some(errs.join("; "))
        },
    }
}
