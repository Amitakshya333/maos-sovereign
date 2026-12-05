use crate::audit::AuditStore;
use crate::config::SovereignConfig;
use crate::server::{start_embedded_daemon, EmbeddedDaemon};
use crate::services::build_app_services;
use crate::tui::client::{
    ChatStreamUpdate, DaemonSnapshot, IngestReportResponse, RingStreamEvent, RingStreamUpdate,
    TuiDaemonClient,
};
use crate::tui::render::{render_frame, TerminalCaps};
use crate::tui::state::{SystemLevel, TuiAction, TuiState};
use console::{Key, Term};
use sovereign_safety::AuditVerifyReport;
use sovereign_types::{KbHit, Result, SovereignError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub url: Option<String>,
    pub token: Option<String>,
    pub port: Option<u16>,
    pub connect_only: bool,
    pub bot: String,
    pub auto_approve: bool,
}

enum AsyncEvent {
    Snapshot(Box<DaemonSnapshot>),
    ApprovalResult {
        id: String,
        allow: bool,
        result: std::result::Result<String, String>,
    },
    KbSearch {
        query: String,
        result: std::result::Result<Vec<KbHit>, String>,
    },
    KbIngest {
        path: String,
        result: std::result::Result<IngestReportResponse, String>,
    },
    ArtifactSaved {
        id: String,
        result: std::result::Result<(PathBuf, usize), String>,
    },
    AuditVerified(std::result::Result<AuditVerifyReport, String>),
    AuditExported(std::result::Result<(PathBuf, usize), String>),
    RingStarted {
        seq: u64,
        result: std::result::Result<String, String>,
    },
    RingCancelled(std::result::Result<(), String>),
    RingUndone {
        journal_id: String,
        result: std::result::Result<serde_json::Value, String>,
    },
    RingResumed {
        seq: u64,
        run_id: String,
        result: std::result::Result<(), String>,
    },
}

struct TerminalGuard {
    term: Term,
    alt_left: bool,
    #[cfg(unix)]
    saved_stty: Option<String>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        let term = Term::stdout();
        if !term.features().is_attended() {
            return Err(SovereignError::Unavailable(
                "sovereign tui requires an interactive terminal (TTY)".to_owned(),
            ));
        }
        #[cfg(unix)]
        let saved_stty = capture_unix_stty();
        let _ = term.features().colors_supported();
        let _ = term.write_str("\x1b[?1049h\x1b[?25l");
        let _ = term.flush();
        Ok(Self {
            term,
            alt_left: false,
            #[cfg(unix)]
            saved_stty,
        })
    }

    fn leave_alt_screen(&mut self) {
        if !self.alt_left {
            self.alt_left = true;
            let _ = self.term.write_str("\x1b[?25h\x1b[?1049l");
            let _ = self.term.flush();
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.leave_alt_screen();
        #[cfg(unix)]
        if let Some(ref saved) = self.saved_stty {
            restore_unix_stty(saved);
        }
    }
}

#[cfg(unix)]
fn tty_stdio_input() -> std::process::Stdio {
    match std::fs::OpenOptions::new().read(true).open("/dev/tty") {
        Ok(file) => std::process::Stdio::from(file),
        Err(_) => std::process::Stdio::inherit(),
    }
}

#[cfg(unix)]
fn capture_unix_stty() -> Option<String> {
    let output = std::process::Command::new("stty")
        .arg("-g")
        .stdin(tty_stdio_input())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let saved = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if saved.is_empty() {
        None
    } else {
        Some(saved)
    }
}

#[cfg(unix)]
fn restore_unix_stty(saved: &str) {
    let _ = std::process::Command::new("stty")
        .arg(saved)
        .stdin(tty_stdio_input())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

pub async fn run_tui(cfg: SovereignConfig, opts: TuiOptions) -> Result<()> {
    let (client, embedded) = connect_or_start_daemon(&cfg, &opts).await?;
    let mut guard = TerminalGuard::enter()?;
    let color_supported = guard.term.features().colors_supported();

    let (key_tx, key_rx) = mpsc::unbounded_channel::<Key>();
    let (ack_tx, ack_rx) = std::sync::mpsc::channel::<bool>();
    let reader_term = guard.term.clone();
    std::thread::spawn(move || {
        while let Ok(key) = reader_term.read_key_raw() {
            if key_tx.send(key).is_err() {
                break;
            }
            match ack_rx.recv() {
                Ok(true) => {}
                Ok(false) | Err(_) => break,
            }
        }
    });

    let mut state = TuiState::new(
        client.base_url().to_owned(),
        embedded.is_some(),
        opts.bot,
        opts.auto_approve,
    );

    // Register and hold the OS Ctrl+C listener across both the event loop and daemon shutdown
    // so Windows does not exit with STATUS_CONTROL_C_EXIT (0xC000013A) before cleanup and
    // Unix finishes TerminalGuard termios restoration before exiting.
    let (sig_tx, mut sig_rx) = mpsc::unbounded_channel::<()>();
    #[cfg(windows)]
    let sig_task = {
        let mut ctrl_c = tokio::signal::windows::ctrl_c().map_err(|e| {
            SovereignError::Internal(format!("failed installing Ctrl+C handler: {e}"))
        })?;
        tokio::spawn(async move {
            while ctrl_c.recv().await.is_some() {
                if sig_tx.send(()).is_err() {
                    break;
                }
            }
        })
    };
    #[cfg(unix)]
    let sig_task = {
        let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .map_err(|e| {
                SovereignError::Internal(format!("failed installing SIGINT handler: {e}"))
            })?;
        tokio::spawn(async move {
            while sigint.recv().await.is_some() {
                if sig_tx.send(()).is_err() {
                    break;
                }
            }
        })
    };
    #[cfg(not(any(windows, unix)))]
    let sig_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = sig_tx.send(());
        }
    });

    let mut key_ch = KeyChannel {
        rx: key_rx,
        ack: ack_tx,
    };
    let result = run_tui_loop(
        &cfg,
        client,
        &mut state,
        &guard.term,
        color_supported,
        &mut key_ch,
        &mut sig_rx,
    )
    .await;

    key_ch.stop();
    guard.leave_alt_screen();
    if let Some(daemon) = embedded {
        daemon.shutdown().await;
    }
    drop(guard);
    sig_task.abort();
    result
}

pub(crate) async fn connect_or_start_daemon(
    cfg: &SovereignConfig,
    opts: &TuiOptions,
) -> Result<(TuiDaemonClient, Option<EmbeddedDaemon>)> {
    let token_from_env = std::env::var("MAOS_SOVEREIGN_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let token_from_file = std::fs::read_to_string(cfg.token_path())
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let resolved_token = opts
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(token_from_env)
        .or(token_from_file)
        .unwrap_or_default();

    if let Some(ref explicit_url) = opts.url {
        let client = TuiDaemonClient::new(explicit_url, resolved_token)
            .map_err(SovereignError::InvalidInput)?;
        return Ok((client, None));
    }

    let configured_port = opts.port.unwrap_or(cfg.port);
    let candidate_url = format!("http://{}:{configured_port}", cfg.bind_host);
    let probe = TuiDaemonClient::new(&candidate_url, resolved_token.clone())
        .map_err(SovereignError::Internal)?;

    if opts.connect_only {
        return Ok((probe, None));
    }

    if probe_existing_daemon(&probe)
        .await
        .map_err(SovereignError::Unavailable)?
    {
        return Ok((probe, None));
    }

    let audit = Arc::new(AuditStore::open(&cfg.data_dir)?);
    let services = build_app_services(cfg, audit, None)?;
    let daemon = start_embedded_daemon(cfg.clone(), Some(configured_port), services).await?;
    let client =
        TuiDaemonClient::new(&daemon.base_url, &daemon.token).map_err(SovereignError::Internal)?;
    Ok((client, Some(daemon)))
}

async fn probe_existing_daemon(probe: &TuiDaemonClient) -> std::result::Result<bool, String> {
    match probe.fetch_health().await {
        Ok(_) => {}
        Err(err) if err.contains("401 Unauthorized") || err.contains("403 Forbidden") => {
            return Err(format!(
                "a daemon is already responding but rejected access; token authentication failed: {err}"
            ));
        }
        Err(_) => return Ok(false),
    }
    if !probe.has_token() {
        return Err(
            "a daemon is already running but no token is available; token authentication failed"
                .to_owned(),
        );
    }
    probe.fetch_status().await.map(|_| true).map_err(|err| {
        format!(
            "a daemon is already running but its status request failed; token authentication failed or the daemon is unavailable: {err}"
        )
    })
}

struct KeyChannel {
    rx: mpsc::UnboundedReceiver<Key>,
    ack: std::sync::mpsc::Sender<bool>,
}

impl KeyChannel {
    fn stop(&self) {
        let _ = self.ack.send(false);
    }
}

async fn run_tui_loop(
    cfg: &SovereignConfig,
    mut client: TuiDaemonClient,
    state: &mut TuiState,
    term: &Term,
    color_supported: bool,
    keys: &mut KeyChannel,
    sig_rx: &mut mpsc::UnboundedReceiver<()>,
) -> Result<()> {
    let (async_tx, mut async_rx) = mpsc::unbounded_channel::<AsyncEvent>();
    let (sse_tx, mut sse_rx) = mpsc::unbounded_channel::<(u64, ChatStreamUpdate)>();
    let (ring_sse_tx, mut ring_sse_rx) = mpsc::unbounded_channel::<(u64, RingStreamUpdate)>();
    let mut chat_task: Option<JoinHandle<()>> = None;
    let mut active_chat_run_id: u64 = 0;
    let mut next_chat_run_id: u64 = 1;
    let mut ring_task: Option<JoinHandle<()>> = None;
    let mut active_ring_seq: u64 = 0;
    let mut next_ring_seq: u64 = 1;
    let mut snapshot_in_flight = false;

    trigger_snapshot(
        &client,
        state.last_audit_seq(),
        &async_tx,
        &mut snapshot_in_flight,
    );

    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut last_size = term.size();
    let mut dirty = true;
    let mut last_frame = String::new();

    loop {
        let cur_size = term.size();
        if cur_size != last_size {
            last_size = cur_size;
            dirty = true;
        }
        if dirty {
            let (rows, cols) = (cur_size.0.max(10), cur_size.1.max(20));
            let caps = TerminalCaps::detect(cols, rows, color_supported);
            let frame = render_frame(state, caps);
            if frame != last_frame {
                let mut out = std::io::BufWriter::new(std::io::stdout().lock());
                let _ = write!(out, "\x1b[H{frame}\x1b[J");
                let _ = out.flush();
                last_frame = frame;
            }
            dirty = false;
        }

        tokio::select! {
            Some(()) = sig_rx.recv() => {
                break;
            }
            maybe_key = keys.rx.recv() => {
                let Some(key) = maybe_key else {
                    break;
                };
                let actions = state.handle_key(key);
                dirty = true;
                let should_quit = dispatch_actions(
                    actions,
                    cfg,
                    &mut client,
                    state,
                    &async_tx,
                    &sse_tx,
                    &mut chat_task,
                    &mut active_chat_run_id,
                    &mut next_chat_run_id,
                    &mut ring_task,
                    &mut active_ring_seq,
                    &mut next_ring_seq,
                    &mut snapshot_in_flight,
                );
                let _ = keys.ack.send(!should_quit);
                if should_quit {
                    break;
                }
            }
            Some((run_id, update)) = sse_rx.recv() => {
                if run_id != active_chat_run_id {
                    continue;
                }
                let is_terminal = matches!(
                    update,
                    ChatStreamUpdate::Done { .. }
                        | ChatStreamUpdate::Error { .. }
                        | ChatStreamUpdate::StreamEndedUnexpectedly
                );
                if is_terminal {
                    chat_task = None;
                }
                let actions = state.apply_chat_update(update);
                dirty = true;
                if dispatch_actions(
                    actions,
                    cfg,
                    &mut client,
                    state,
                    &async_tx,
                    &sse_tx,
                    &mut chat_task,
                    &mut active_chat_run_id,
                    &mut next_chat_run_id,
                    &mut ring_task,
                    &mut active_ring_seq,
                    &mut next_ring_seq,
                    &mut snapshot_in_flight,
                ) {
                    break;
                }
            }
            Some((seq, update)) = ring_sse_rx.recv() => {
                if seq != active_ring_seq {
                    continue;
                }
                let is_terminal = matches!(
                    update,
                    RingStreamUpdate::Event(
                        RingStreamEvent::Done { .. } | RingStreamEvent::Error { .. }
                    ) | RingStreamUpdate::StreamEndedUnexpectedly
                );
                if is_terminal {
                    ring_task = None;
                }
                let actions = state.apply_ring_update(update);
                dirty = true;
                if dispatch_actions(
                    actions,
                    cfg,
                    &mut client,
                    state,
                    &async_tx,
                    &sse_tx,
                    &mut chat_task,
                    &mut active_chat_run_id,
                    &mut next_chat_run_id,
                    &mut ring_task,
                    &mut active_ring_seq,
                    &mut next_ring_seq,
                    &mut snapshot_in_flight,
                ) {
                    break;
                }
            }
            Some(ev) = async_rx.recv() => {
                match ev {
                    AsyncEvent::Snapshot(snap) => {
                        snapshot_in_flight = false;
                        state.apply_snapshot(*snap);
                    }
                    AsyncEvent::ApprovalResult { id, allow, result } => {
                        match result {
                            Ok(decision) => state.mark_approval_decision(&id, allow, true, &decision),
                            Err(err) => state.mark_approval_decision(&id, allow, false, &err),
                        }
                        trigger_snapshot(&client, state.last_audit_seq(), &async_tx, &mut snapshot_in_flight);
                    }
                    AsyncEvent::KbSearch { query, result } => {
                        state.apply_kb_search_result(&query, result);
                    }
                    AsyncEvent::KbIngest { path, result } => {
                        state.apply_kb_ingest_result(&path, result);
                        trigger_snapshot(&client, state.last_audit_seq(), &async_tx, &mut snapshot_in_flight);
                    }
                    AsyncEvent::ArtifactSaved { id, result } => {
                        match result {
                            Ok((saved_path, bytes)) => {
                                let msg = format!(
                                    "Saved artifact {id} ({bytes} B) -> {}",
                                    display_clean_path(&saved_path)
                                );
                                state.artifact_last_saved = Some(msg.clone());
                                state.set_status(SystemLevel::Ok, msg);
                            }
                            Err(err) => {
                                state.set_status(SystemLevel::Error, format!("Download {id} failed: {err}"));
                            }
                        }
                    }
                    AsyncEvent::AuditVerified(res) => {
                        state.apply_audit_verify_result(res);
                    }
                    AsyncEvent::AuditExported(res) => {
                        match res {
                            Ok((saved_path, count)) => {
                                state.set_status(
                                    SystemLevel::Ok,
                                    format!(
                                        "Exported {count} audit event(s) -> {}",
                                        display_clean_path(&saved_path)
                                    ),
                                );
                            }
                            Err(err) => {
                                state.set_status(SystemLevel::Error, format!("Audit export failed: {err}"));
                            }
                        }
                    }
                    AsyncEvent::RingStarted { seq, result } => {
                        if seq != active_ring_seq {
                            continue;
                        }
                        match result {
                            Ok(run_id) => {
                                state.apply_ring_started(&run_id);
                                ring_task = Some(spawn_ring_stream(
                                    client.clone(),
                                    run_id,
                                    None,
                                    seq,
                                    ring_sse_tx.clone(),
                                ));
                            }
                            Err(err) => state.apply_ring_start_failed(&err),
                        }
                    }
                    AsyncEvent::RingResumed { seq, run_id, result } => {
                        if seq != active_ring_seq {
                            continue;
                        }
                        match result {
                            Ok(()) => {
                                state.apply_ring_started(&run_id);
                                ring_task = Some(spawn_ring_stream(
                                    client.clone(),
                                    run_id,
                                    Some(0),
                                    seq,
                                    ring_sse_tx.clone(),
                                ));
                            }
                            Err(err) => state.apply_ring_start_failed(&err),
                        }
                    }
                    AsyncEvent::RingCancelled(result) => {
                        if let Err(err) = result {
                            state.set_status(
                                SystemLevel::Error,
                                format!("Ring cancel failed: {err}"),
                            );
                        }
                    }
                    AsyncEvent::RingUndone { journal_id, result } => {
                        state.apply_ring_undo_result(&journal_id, result);
                        trigger_snapshot(
                            &client,
                            state.last_audit_seq(),
                            &async_tx,
                            &mut snapshot_in_flight,
                        );
                    }
                }
                dirty = true;
            }
            _ = tick.tick() => {
                trigger_snapshot(&client, state.last_audit_seq(), &async_tx, &mut snapshot_in_flight);
                dirty = true;
            }
        }
    }

    if let Some(handle) = chat_task.take() {
        handle.abort();
    }
    if let Some(handle) = ring_task.take() {
        handle.abort();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn dispatch_actions(
    actions: Vec<TuiAction>,
    cfg: &SovereignConfig,
    client: &mut TuiDaemonClient,
    state: &mut TuiState,
    async_tx: &mpsc::UnboundedSender<AsyncEvent>,
    sse_tx: &mpsc::UnboundedSender<(u64, ChatStreamUpdate)>,
    chat_task: &mut Option<JoinHandle<()>>,
    active_chat_run_id: &mut u64,
    next_chat_run_id: &mut u64,
    ring_task: &mut Option<JoinHandle<()>>,
    active_ring_seq: &mut u64,
    next_ring_seq: &mut u64,
    snapshot_in_flight: &mut bool,
) -> bool {
    for action in actions {
        match action {
            TuiAction::Quit => return true,
            TuiAction::RefreshSnapshot => {
                trigger_snapshot(client, state.last_audit_seq(), async_tx, snapshot_in_flight);
            }
            TuiAction::StartChat {
                bot_id,
                prompt,
                attachments,
            } => {
                if let Some(handle) = chat_task.take() {
                    handle.abort();
                }
                let run_id = *next_chat_run_id;
                *next_chat_run_id = next_chat_run_id.saturating_add(1);
                *active_chat_run_id = run_id;
                let c = client.clone();
                let out_tx = sse_tx.clone();
                *chat_task = Some(tokio::spawn(async move {
                    let (inner_tx, mut inner_rx) = mpsc::unbounded_channel();
                    let forward = tokio::spawn(async move {
                        while let Some(ev) = inner_rx.recv().await {
                            if out_tx.send((run_id, ev)).is_err() {
                                break;
                            }
                        }
                    });
                    c.stream_chat(&bot_id, &prompt, &attachments, inner_tx)
                        .await;
                    let _ = forward.await;
                }));
            }
            TuiAction::CancelChat => {
                *active_chat_run_id = 0;
                if let Some(handle) = chat_task.take() {
                    handle.abort();
                }
                trigger_snapshot(client, state.last_audit_seq(), async_tx, snapshot_in_flight);
            }
            TuiAction::DecideApproval { id, allow } => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.decide_approval(&id, allow).await;
                    let _ = tx.send(AsyncEvent::ApprovalResult { id, allow, result });
                });
            }
            TuiAction::SearchKb { query, limit } => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.search_kb(&query, limit).await;
                    let _ = tx.send(AsyncEvent::KbSearch { query, result });
                });
            }
            TuiAction::IngestKb { path } => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.ingest_kb(&path).await;
                    let _ = tx.send(AsyncEvent::KbIngest { path, result });
                });
            }
            TuiAction::DownloadArtifact { id } => {
                let c = client.clone();
                let tx = async_tx.clone();
                let workspace_root = cfg.workspace_root.clone();
                tokio::spawn(async move {
                    let result = download_to_workspace(&c, &id, &workspace_root).await;
                    let _ = tx.send(AsyncEvent::ArtifactSaved { id, result });
                });
            }
            TuiAction::VerifyAudit => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.verify_audit().await;
                    let _ = tx.send(AsyncEvent::AuditVerified(result));
                });
            }
            TuiAction::ExportAudit => {
                let events = state.audit_events.clone();
                let workspace_root = cfg.workspace_root.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        export_audit_to_workspace(&workspace_root, &events)
                    })
                    .await
                    .map_err(|e| format!("export join failed: {e}"))
                    .and_then(|inner| inner);
                    let _ = tx.send(AsyncEvent::AuditExported(res));
                });
            }
            TuiAction::SetToken { token } => {
                client.set_token(token);
                trigger_snapshot(client, state.last_audit_seq(), async_tx, snapshot_in_flight);
            }
            TuiAction::StartRingRun {
                prompt,
                mode,
                auto_approve,
            } => {
                if let Some(handle) = ring_task.take() {
                    handle.abort();
                }
                let seq = *next_ring_seq;
                *next_ring_seq = next_ring_seq.saturating_add(1);
                *active_ring_seq = seq;
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.ring_start(&prompt, mode, auto_approve).await;
                    let _ = tx.send(AsyncEvent::RingStarted { seq, result });
                });
            }
            TuiAction::CancelRingRun { run_id } => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.ring_cancel(&run_id).await;
                    let _ = tx.send(AsyncEvent::RingCancelled(result));
                });
            }
            TuiAction::RingUndo { journal_id } => {
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.ring_undo(&journal_id).await;
                    let _ = tx.send(AsyncEvent::RingUndone { journal_id, result });
                });
            }
            TuiAction::RingResume { run_id } => {
                if let Some(handle) = ring_task.take() {
                    handle.abort();
                }
                let seq = *next_ring_seq;
                *next_ring_seq = next_ring_seq.saturating_add(1);
                *active_ring_seq = seq;
                let c = client.clone();
                let tx = async_tx.clone();
                tokio::spawn(async move {
                    let result = c.ring_resume(&run_id).await;
                    let _ = tx.send(AsyncEvent::RingResumed {
                        seq,
                        run_id,
                        result,
                    });
                });
            }
        }
    }
    false
}

fn spawn_ring_stream(
    client: TuiDaemonClient,
    run_id: String,
    after: Option<i64>,
    seq: u64,
    out_tx: mpsc::UnboundedSender<(u64, RingStreamUpdate)>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (inner_tx, mut inner_rx) = mpsc::unbounded_channel();
        let forward = tokio::spawn(async move {
            while let Some(ev) = inner_rx.recv().await {
                if out_tx.send((seq, ev)).is_err() {
                    break;
                }
            }
        });
        client.ring_stream(&run_id, after, inner_tx).await;
        let _ = forward.await;
    })
}

fn trigger_snapshot(
    client: &TuiDaemonClient,
    last_seq: Option<u64>,
    async_tx: &mpsc::UnboundedSender<AsyncEvent>,
    in_flight: &mut bool,
) {
    if *in_flight {
        return;
    }
    *in_flight = true;
    let since = last_seq.map(|s| s.saturating_add(1)).unwrap_or(0);
    let c = client.clone();
    let tx = async_tx.clone();
    tokio::spawn(async move {
        let snap = c.fetch_snapshot(since).await;
        let _ = tx.send(AsyncEvent::Snapshot(Box::new(snap)));
    });
}

fn display_clean_path(path: &Path) -> String {
    let raw = path.display().to_string();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
}

fn ensure_confined_downloads_dir(workspace_root: &Path) -> std::result::Result<PathBuf, String> {
    let downloads_dir = workspace_root.join("downloads");
    std::fs::create_dir_all(&downloads_dir)
        .map_err(|e| format!("failed creating '{}': {e}", downloads_dir.display()))?;
    let canon_ws = std::fs::canonicalize(workspace_root)
        .map_err(|e| format!("workspace canonicalize failed: {e}"))?;
    let canon_dl = std::fs::canonicalize(&downloads_dir)
        .map_err(|e| format!("downloads canonicalize failed: {e}"))?;
    if !canon_dl.starts_with(&canon_ws) {
        return Err("downloads directory escaped workspace_root".to_owned());
    }
    Ok(canon_dl)
}

async fn download_to_workspace(
    client: &TuiDaemonClient,
    id: &str,
    workspace_root: &Path,
) -> std::result::Result<(PathBuf, usize), String> {
    let dl = client.download_artifact(id).await?;
    let ws = workspace_root.to_path_buf();
    let safe_name = sanitize_download_filename(&dl.filename, id);
    let byte_len = dl.bytes.len();
    let dest = tokio::task::spawn_blocking(move || -> std::result::Result<PathBuf, String> {
        let canon_dl = ensure_confined_downloads_dir(&ws)?;
        let target = canon_dl.join(&safe_name);
        std::fs::write(&target, &dl.bytes)
            .map_err(|e| format!("failed writing '{}': {e}", target.display()))?;
        Ok(target)
    })
    .await
    .map_err(|e| format!("download join error: {e}"))??;
    Ok((dest, byte_len))
}

fn export_audit_to_workspace(
    workspace_root: &Path,
    events: &[sovereign_types::AuditEvent],
) -> std::result::Result<(PathBuf, usize), String> {
    let canon_dl = ensure_confined_downloads_dir(workspace_root)?;
    let target = canon_dl.join("audit_export.json");
    let json = serde_json::to_string_pretty(&serde_json::json!({ "events": events }))
        .map_err(|e| format!("failed serializing audit export: {e}"))?;
    std::fs::write(&target, json)
        .map_err(|e| format!("failed writing '{}': {e}", target.display()))?;
    Ok((target, events.len()))
}

fn sanitize_download_filename(raw: &str, id: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        format!("{id}.bin")
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod daemon_probe_tests {
    use super::*;
    use axum::routing::get;
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn healthy_daemon_with_rejected_token_is_not_treated_as_absent() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/health",
                get(|| async {
                    Json(serde_json::json!({
                        "status": "ok",
                        "version": "test",
                        "mode": "test"
                    }))
                }),
            )
            .route(
                "/api/status",
                get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = TuiDaemonClient::new(format!("http://{addr}"), "wrong-token").unwrap();

        let err = probe_existing_daemon(&client).await.unwrap_err();
        assert!(err.contains("daemon is already running"));
        assert!(err.contains("authentication failed"));

        server.abort();
    }
}
