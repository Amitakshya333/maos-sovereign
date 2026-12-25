//! Phase 2 TUI shell runner: terminal guard, event reader thread, daemon
//! polling, supervised Ring SSE watcher, and `ShellCommand` execution.

use super::approval_card::{ApprovalTier, BoundApprovalCard};
use super::render::render_shell;
use super::state::{
    is_loopback_url, ConnectionState, RingFeedItem, ShellCommand, ShellOptions, ShellState,
    StatusSnapshot, ViewId,
};
use super::theme::{ColorMode, ThemeId};
use crate::cli_output::TerminalCapabilities;
use crate::config::SovereignConfig;
use crate::daemon_client::core::ApprovalDecisionRequest;
use crate::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use crate::daemon_client::ring::{RingStartRunRequest, RingStreamFrameEvent};
use crate::daemon_client::{connect_or_start, ConnectionOptions, DaemonClient};
use crate::terminal_prefs::{MotionMode, TerminalPrefs, TerminalTheme};
use crossterm::event::{self, EnableBracketedPaste, DisableBracketedPaste, Event, KeyEvent, KeyEventKind};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use sovereign_agent::ring::{AutoApprove, RunMode};
use sovereign_types::SovereignError;
use std::io::{self, IsTerminal, Write as _};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

/// Input forwarded from the blocking crossterm reader thread.
enum ShellInput {
    Key(KeyEvent),
    Paste(String),
    Resize,
}

/// Guaranteed terminal teardown (raw mode off, alternate screen left,
/// bracketed paste off, cursor shown) on drop, including panic unwind.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = crossterm::execute!(out, DisableBracketedPaste, crossterm::cursor::Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

struct SseWatcher {
    cancel: watch::Sender<bool>,
    rx: mpsc::UnboundedReceiver<SupervisedUpdate<RingStreamFrameEvent>>,
    handle: tokio::task::JoinHandle<()>,
}

fn stop_watcher(watcher: &mut Option<SseWatcher>) {
    if let Some(watcher) = watcher.take() {
        let _ = watcher.cancel.send(true);
        watcher.handle.abort();
    }
}

fn start_watcher(client: &DaemonClient, run_id: &str, watcher: &mut Option<SseWatcher>) {
    stop_watcher(watcher);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, rx) = mpsc::unbounded_channel();
    let client = client.clone();
    let run_id = run_id.to_owned();
    let handle = tokio::spawn(async move {
        let _ = client
            .ring_stream_events_supervised(
                &run_id,
                None,
                ReconnectPolicy {
                    initial_delay: Duration::from_millis(250),
                    max_delay: Duration::from_secs(5),
                    multiplier: 2,
                    max_attempts: None,
                },
                cancel_rx,
                tx,
            )
            .await;
    });
    *watcher = Some(SseWatcher {
        cancel: cancel_tx,
        rx,
        handle,
    });
}

async fn next_sse(
    watcher: &mut Option<SseWatcher>,
) -> Option<SupervisedUpdate<RingStreamFrameEvent>> {
    match watcher.as_mut() {
        Some(watcher) => watcher.rx.recv().await,
        None => std::future::pending().await,
    }
}

fn ring_bell() {
    print!("\x07");
    let _ = io::stdout().flush();
}

fn prefs_theme_str(theme_id: ThemeId) -> &'static str {
    match theme_id {
        ThemeId::Dark => "obsidian",
        ThemeId::Light => "light",
        ThemeId::HighContrast => "high_contrast",
    }
}

async fn refresh_status(
    state: &mut ShellState,
    client: &DaemonClient,
    last_ok: &mut Option<Instant>,
) -> Vec<ShellCommand> {
    let health = match client.fetch_health().await {
        Ok(health) => health,
        Err(err) => {
            state.connection = ConnectionState::DaemonDown {
                reason: err.message,
            };
            return Vec::new();
        }
    };
    let info = match client.fetch_status().await {
        Ok(info) => info,
        Err(err) => {
            let reason = err.message.clone();
            state.connection = ConnectionState::Disconnected { reason };
            state.set_banner(format!("status: {err}"), true);
            return Vec::new();
        }
    };
    let mut snap = StatusSnapshot::from_daemon_status(&info);
    snap.instance_id = health.instance_id;
    snap.version = Some(health.version);
    snap.daemon_mode = Some(health.mode);
    state.apply_status(snap);

    let requests = match client.fetch_approvals().await {
        Ok(requests) => requests,
        Err(err) => {
            state.set_banner(format!("approvals: {err}"), true);
            return Vec::new();
        }
    };
    *last_ok = Some(Instant::now());
    let existing_ids: Vec<String> = state
        .approvals
        .cards
        .iter()
        .map(|card| card.approval_id.clone())
        .collect();
    let incoming_ids: Vec<String> = requests
        .iter()
        .map(|req| BoundApprovalCard::from_request(req).approval_id)
        .collect();
    let mut commands = Vec::new();
    for request in &requests {
        let card = BoundApprovalCard::from_request(request);
        if existing_ids.contains(&card.approval_id) {
            state.approvals.upsert_card(card);
        } else {
            commands.extend(state.apply_approval_arrived(card));
        }
    }
    for id in &existing_ids {
        if !incoming_ids.contains(id) {
            state.approvals.remove_by_id(id);
        }
    }
    commands
}

async fn execute_commands(
    commands: Vec<ShellCommand>,
    state: &mut ShellState,
    client: &DaemonClient,
    cfg: &SovereignConfig,
    watcher: &mut Option<SseWatcher>,
    last_ok: &mut Option<Instant>,
) -> bool {
    for command in commands {
        if execute_command(command, state, client, cfg, watcher, last_ok).await {
            return true;
        }
    }
    false
}

async fn execute_command(
    command: ShellCommand,
    state: &mut ShellState,
    client: &DaemonClient,
    cfg: &SovereignConfig,
    watcher: &mut Option<SseWatcher>,
    last_ok: &mut Option<Instant>,
) -> bool {
    match command {
        ShellCommand::Quit => return true,
        ShellCommand::Refresh => {
            let commands = refresh_status(state, client, last_ok).await;
            for follow_up in commands {
                if Box::pin(execute_command(follow_up, state, client, cfg, watcher, last_ok)).await {
                    return true;
                }
            }
        }
        ShellCommand::StartRingRun { prompt, dry_run } => {
            state.dry_run = dry_run;
            let request = RingStartRunRequest {
                prompt,
                attachments: Vec::new(),
                mode: if dry_run { RunMode::DryRun } else { RunMode::Run },
                auto_approve: if state.auto_approve_safe {
                    AutoApprove::Safe
                } else {
                    AutoApprove::None
                },
                client: "tui".to_owned(),
                thread_id: None,
                model_id: None,
                enable_thinking: false,
                bot_id: state.bot.clone(),
            };
            match client.ring_start_run(&request).await {
                Ok(response) => {
                    state.active_run_id = Some(response.run_id.clone());
                    state.active_view = ViewId::Ring;
                    state.approvals.set_visible_flags(&[]);
                    state.push_ring_item(RingFeedItem {
                        seq: None,
                        kind: "status".to_owned(),
                        text: format!("run started: {}", response.run_id),
                        is_gap: false,
                    });
                    start_watcher(client, &response.run_id, watcher);
                }
                Err(err) => state.set_banner(format!("start run failed: {err}"), true),
            }
        }
        ShellCommand::CancelRingRun { run_id } => {
            match run_id.or_else(|| state.active_run_id.clone()) {
                Some(run_id) => match client.ring_cancel_run(&run_id).await {
                    Ok(_) => {
                        state.set_banner(format!("cancel requested for {run_id}"), false);
                    }
                    Err(err) => state.set_banner(format!("cancel failed: {err}"), true),
                },
                None => state.set_banner("no active run to cancel", true),
            }
        }
        ShellCommand::ResumeRingRun { run_id } => {
            match run_id.or_else(|| state.active_run_id.clone()) {
                Some(run_id) => match client.ring_resume_run(&run_id).await {
                    Ok(_) => {
                        state.active_run_id = Some(run_id.clone());
                        state.active_view = ViewId::Ring;
                        state.approvals.set_visible_flags(&[]);
                        state.push_ring_item(RingFeedItem {
                            seq: None,
                            kind: "status".to_owned(),
                            text: format!("run resumed: {run_id}"),
                            is_gap: false,
                        });
                        start_watcher(client, &run_id, watcher);
                    }
                    Err(err) => state.set_banner(format!("resume failed: {err}"), true),
                },
                None => state.set_banner("no run id to resume", true),
            }
        }
        ShellCommand::Undo { journal_id } => match journal_id {
            Some(journal_id) => match client.ring_undo(&journal_id).await {
                Ok(result) => {
                    let is_error = !result.failed.is_empty();
                    state.set_banner(
                        format!(
                            "undo {journal_id}: {} op(s) undone, {} failed",
                            result.undone,
                            result.failed.len()
                        ),
                        is_error,
                    );
                }
                Err(err) => state.set_banner(format!("undo failed: {err}"), true),
            },
            None => match client.ring_list_undo().await {
                Ok(journals) => {
                    state.push_ring_item(RingFeedItem {
                        seq: None,
                        kind: "status".to_owned(),
                        text: format!("undo journals: {}", journals.len()),
                        is_gap: false,
                    });
                    state.set_banner(
                        format!("{} undo journal(s); use /undo <id> to run one", journals.len()),
                        false,
                    );
                }
                Err(err) => state.set_banner(format!("list undo failed: {err}"), true),
            },
        },
        ShellCommand::SubmitApproval(action) => {
            if action.allow {
                let latest = match client.fetch_approvals().await {
                    Ok(list) => list,
                    Err(err) => {
                        state.set_banner(
                            format!("could not verify approval state before submit: {err}"),
                            true,
                        );
                        return false;
                    }
                };
                let Some(fresh_req) = latest.iter().find(|r| r.id == action.approval_id) else {
                    state.approvals.remove_by_id(&action.approval_id);
                    state.set_banner("approval is no longer pending", true);
                    return false;
                };
                let fresh_card = BoundApprovalCard::from_request(fresh_req);
                if !fresh_card.policy_violations.is_empty() {
                    state.approvals.upsert_card(fresh_card);
                    state.set_banner("approval blocked by policy violation", true);
                    return false;
                }
                let is_strict_email =
                    fresh_card.tier == ApprovalTier::Strict || fresh_card.is_email_send;
                if is_strict_email
                    && action.draft_sha256.as_deref() != fresh_card.draft_sha256.as_deref()
                {
                    state.approvals.upsert_card(fresh_card);
                    state.set_banner(
                        "email draft changed on daemon; review and type /send again",
                        true,
                    );
                    return false;
                }
            }
            let decision = ApprovalDecisionRequest {
                allow: action.allow,
                edits: None,
                exclude_ops: Vec::new(),
            };
            match client.decide_approval(&action.approval_id, &decision).await {
                Ok(_) => {
                    state.approvals.remove_by_id(&action.approval_id);
                }
                Err(err) => state.set_banner(format!("approval decision failed: {err}"), true),
            }
        }
        ShellCommand::SetDryRun(enabled) => {
            state.dry_run = enabled;
        }
        ShellCommand::SetTheme(theme_id) => {
            state.set_theme(theme_id);
            let path = TerminalPrefs::path_for(&cfg.data_dir);
            if let Err(err) = TerminalPrefs::update_field_atomic(&path, "theme", prefs_theme_str(theme_id)) {
                state.set_banner(format!("theme applied; prefs write failed: {err}"), true);
            }
        }
        ShellCommand::DiveEmergencyStop => {
            // Best-effort: the daemon stop endpoint is keyed by Dive run id,
            // which the Phase 2 shell does not track, so the shell can only
            // disarm its local Dive state and surface the stop request.
            state.dive_active = false;
            state.set_banner(
                "Dive emergency stop requested (no Dive run id tracked by the shell)",
                true,
            );
        }
        ShellCommand::RingBell => ring_bell(),
    }
    false
}

async fn handle_input(
    input: ShellInput,
    state: &mut ShellState,
    client: &DaemonClient,
    cfg: &SovereignConfig,
    watcher: &mut Option<SseWatcher>,
    last_ok: &mut Option<Instant>,
) -> bool {
    match input {
        ShellInput::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return false;
            }
            let commands = state.handle_key(key);
            execute_commands(commands, state, client, cfg, watcher, last_ok).await
        }
        ShellInput::Paste(text) => {
            let commands = state.handle_paste(&text);
            execute_commands(commands, state, client, cfg, watcher, last_ok).await
        }
        ShellInput::Resize => false,
    }
}

/// Run the Phase 2 TUI shell until quit. Fails closed without a TTY.
pub async fn run_tui_shell(cfg: SovereignConfig, opts: ShellOptions) -> sovereign_types::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(SovereignError::Unavailable(
            "sovereign tui requires an interactive terminal (TTY)".to_owned(),
        ));
    }

    let caps = TerminalCapabilities::detect();
    let prefs = TerminalPrefs::load(&TerminalPrefs::path_for(&cfg.data_dir));
    let mut opts = opts;
    // `ShellOptions.theme` defaults to Dark; when it still holds the default,
    // a persisted terminal preference wins. An explicit non-Dark choice wins.
    if !opts.theme_explicit {
        opts.theme = match prefs.theme {
            TerminalTheme::Obsidian | TerminalTheme::Slate => ThemeId::Dark,
            TerminalTheme::Light => ThemeId::Light,
            TerminalTheme::HighContrast => ThemeId::HighContrast,
        };
    }
    if prefs.motion == MotionMode::Reduced {
        opts.reduced_motion = true;
    }
    let color_mode = ColorMode::detect(opts.no_color || !caps.color);

    let connection_opts = ConnectionOptions {
        url: opts.base_url.clone(),
        token: opts.token.clone(),
        port: opts.port,
        connect_only: opts.connect_only,
    };
    let connected = connect_or_start(&cfg, &connection_opts).await?;
    let client = connected.client;
    let mut embedded = connected.embedded;

    let mut state = ShellState::new(opts, color_mode, caps.unicode);
    state.dive_available = is_loopback_url(client.base_url());
    state.base_url = Some(client.base_url().to_owned());

    if let Err(err) = enable_raw_mode() {
        if let Some(daemon) = embedded.take() {
            daemon.shutdown().await;
        }
        return Err(SovereignError::Io(format!("failed to enable raw mode: {err}")));
    }
    let terminal_guard = TerminalGuard;
    {
        let mut out = io::stdout();
        if let Err(err) = crossterm::execute!(out, EnterAlternateScreen, EnableBracketedPaste) {
            drop(terminal_guard);
            if let Some(daemon) = embedded.take() {
                daemon.shutdown().await;
            }
            return Err(SovereignError::Io(format!(
                "failed to enter alternate screen: {err}"
            )));
        }
    }
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(term) => term,
        Err(err) => {
            drop(terminal_guard);
            if let Some(daemon) = embedded.take() {
                daemon.shutdown().await;
            }
            return Err(SovereignError::Io(format!("failed to create terminal: {err}")));
        }
    };
    if let Err(err) = terminal.hide_cursor() {
        drop(terminal_guard);
        if let Some(daemon) = embedded.take() {
            daemon.shutdown().await;
        }
        return Err(SovereignError::Io(format!("failed to hide cursor: {err}")));
    }

    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<ShellInput>();
    std::thread::spawn(move || loop {
        match event::read() {
            Ok(Event::Key(key)) => {
                if input_tx.send(ShellInput::Key(key)).is_err() {
                    break;
                }
            }
            Ok(Event::Paste(text)) => {
                if input_tx.send(ShellInput::Paste(text)).is_err() {
                    break;
                }
            }
            Ok(Event::Resize(_, _)) => {
                if input_tx.send(ShellInput::Resize).is_err() {
                    break;
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    });

    let mut watcher: Option<SseWatcher> = None;
    let mut last_ok: Option<Instant> = None;
    let mut poll_interval = tokio::time::interval(Duration::from_secs(2));
    let mut tick_interval = tokio::time::interval(Duration::from_millis(250));
    let mut result: sovereign_types::Result<()> = Ok(());

    'outer: loop {
        if let Err(err) = terminal.draw(|frame| render_shell(frame, &state)) {
            result = Err(SovereignError::Io(format!("draw failed: {err}")));
            break;
        }
        tokio::select! {
            biased;
            maybe_input = input_rx.recv() => {
                let Some(input) = maybe_input else { break 'outer; };
                let mut quit = handle_input(input, &mut state, &client, &cfg, &mut watcher, &mut last_ok).await;
                while !quit {
                    match input_rx.try_recv() {
                        Ok(input) => {
                            quit = handle_input(input, &mut state, &client, &cfg, &mut watcher, &mut last_ok).await;
                        }
                        Err(_) => break,
                    }
                }
                if quit {
                    break 'outer;
                }
            }
            maybe_update = next_sse(&mut watcher) => {
                let Some(update) = maybe_update else {
                    watcher = None;
                    continue 'outer;
                };
                let terminal_update = matches!(
                    update,
                    SupervisedUpdate::Closed | SupervisedUpdate::Error { .. }
                );
                let commands = state.apply_ring_update(&update);
                if execute_commands(commands, &mut state, &client, &cfg, &mut watcher, &mut last_ok).await {
                    break 'outer;
                }
                if terminal_update {
                    stop_watcher(&mut watcher);
                }
            }
            _ = poll_interval.tick() => {
                let commands = refresh_status(&mut state, &client, &mut last_ok).await;
                if execute_commands(commands, &mut state, &client, &cfg, &mut watcher, &mut last_ok).await {
                    break 'outer;
                }
            }
            _ = tick_interval.tick() => {
                state.tick = state.tick.saturating_add(1);
                if let Some(last) = last_ok {
                    let age_secs = last.elapsed().as_secs();
                    if age_secs > 10 && matches!(state.connection, ConnectionState::Connected) {
                        state.connection = ConnectionState::Stale { age_secs };
                    }
                }
            }
        }
    }

    stop_watcher(&mut watcher);
    drop(terminal_guard);
    if let Some(daemon) = embedded.take() {
        daemon.shutdown().await;
    }
    result
}
