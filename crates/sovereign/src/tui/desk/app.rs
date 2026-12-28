//! Desk TUI entry point: terminal guard, panic hook, first paint before connecting,
//! coalesced event loop, frame cadence, and root `render`.

use super::canvas::{Canvas, Ink};
use super::chrome;
use super::dive;
use super::face::{default_faces, FaceSet};
use super::input;
use super::msg::{key_from, Act, CoreFx, CoreMsg, Fx, Msg, Room};
use super::net::{self, Ctx};
use super::overlays;
use super::rooms;
use super::rows::now_rfc3339;
use super::state::{DeskState, NAP_SECS};
use super::text;
use crate::cli_output::TerminalCapabilities;
use crate::config::SovereignConfig;
use crate::daemon_client::{connect_or_start, ConnectionOptions};
use crate::terminal_prefs::{FacePref, MotionMode, TerminalPrefs, TerminalTheme};
use crate::tui::input_reader::{spawn_reader, ShellInput};
use crate::tui::shell::state::{is_loopback_url, ShellOptions};
use crate::tui::shell::theme::{ColorMode, ThemeId};
#[cfg(not(windows))]
use crossterm::event::DisableBracketedPaste;
#[cfg(windows)]
use crossterm::event::DisableMouseCapture;
use crossterm::event::MouseEventKind;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use sovereign_types::SovereignError;
use std::io::{self, IsTerminal, Write as _};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const FAST_POLL_INTERVAL: Duration = Duration::from_secs(2);
const SLOW_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// Restore terminal state completely (raw mode, alternate screen, mouse, paste, cursor).
fn restore_terminal() {
    let mut out = io::stdout();
    #[cfg(not(windows))]
    {
        let _ = out.write_all(b"\x1b[0m\x1b[?1000l\x1b[?1006l");
        let _ = crossterm::execute!(
            out,
            DisableBracketedPaste,
            crossterm::cursor::Show,
            LeaveAlternateScreen
        );
    }
    #[cfg(windows)]
    {
        let _ = crossterm::execute!(
            out,
            DisableMouseCapture,
            crossterm::cursor::Show,
            LeaveAlternateScreen
        );
    }
    let _ = disable_raw_mode();
    let _ = out.flush();
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn set_mouse_capture(enabled: bool) {
    let mut out = io::stdout();
    #[cfg(not(windows))]
    {
        let seq = if enabled {
            b"\x1b[?1000h\x1b[?1006h"
        } else {
            b"\x1b[?1000l\x1b[?1006l"
        };
        let _ = out.write_all(seq);
        let _ = out.flush();
    }
    #[cfg(windows)]
    {
        if enabled {
            let _ = crossterm::execute!(out, crossterm::event::EnableMouseCapture);
        } else {
            let _ = crossterm::execute!(out, crossterm::event::DisableMouseCapture);
        }
    }
}

/// Milliseconds until the next frame when nothing happens.
pub fn next_frame_ms(s: &DeskState) -> u64 {
    if s.still {
        if s.has_visible_working() || s.dive.has_countdown() {
            return 250;
        }
        return 1000;
    }
    if s.is_animating() {
        return 40;
    }
    let awake = s.now - s.life.woke <= NAP_SECS;
    let faces_visible = matches!(
        s.room,
        Room::Home | Room::Team | Room::Inbox | Room::Routines
    );
    if awake && faces_visible {
        125
    } else {
        1000
    }
}

/// Render one complete frame in prototype order:
/// too small -> room -> popup -> top bar edge -> top bar -> Dive panel -> overlay.
pub fn render(s: &mut DeskState, w: i32, h: i32) -> Canvas<Act> {
    s.size = (w, h);
    s.shown_card = None;
    s.popup = None;

    let mut c = Canvas::new(w, h, s.tones.canvas, s.tones, s.look);

    if w < 60 || h < 18 {
        let label = "Make this pane at least 60 × 18";
        let fx = (w / 2 - 3).max(0);
        let fy = (h / 2 - 3).max(0);
        let name = s.data.mate_name("lead");
        let looks = super::face::looks_for("lead");
        s.faces.draw(
            &mut c,
            fx,
            fy,
            5,
            2,
            &name,
            looks,
            s.now,
            super::face::Pose::default(),
        );
        let tx = ((w - text::len(label) as i32) / 2).max(0);
        c.put(
            tx,
            h / 2,
            &text::cut(label, w.max(0) as usize),
            s.tones.text2,
            Ink::default(),
        );
        s.sync_first_seen();
        return c;
    }

    // C1-10 (pending Unit A merge): uncomment once `rooms::team::tick_reveal` lands in `team.rs`:
    // if s.room == Room::Team && !s.still { rooms::team::tick_reveal(s); }
    match s.room {
        Room::Home => rooms::home::draw(&mut c, s),
        Room::Team => rooms::team::draw(&mut c, s),
        Room::Code => rooms::code::draw(&mut c, s),
        Room::Inbox => rooms::inbox::draw(&mut c, s),
        Room::Routines => rooms::routines::draw(&mut c, s),
        Room::Library => rooms::library::draw(&mut c, s),
        Room::System => rooms::system::draw(&mut c, s),
    }

    chrome::draw_popup(&mut c, s);
    chrome::topbar(&mut c, s);
    dive::draw(&mut c, s);
    overlays::draw(&mut c, s);

    s.sync_first_seen();
    c
}

fn dispatch_fx(fx_list: Vec<Fx>, ctx: &Option<Ctx>, state: &DeskState) {
    let Some(ref ctx) = ctx else {
        return;
    };
    for fx in fx_list {
        // Avoid overlapping background work when already disconnected except explicit refresh/save.
        let _ = state.data.conn;
        net::run(fx, ctx);
    }
}

/// Entry point for `MAOS_DESK=1 sovereign tui`.
pub async fn run_desk(cfg: SovereignConfig, opts: ShellOptions) -> sovereign_types::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(SovereignError::Unavailable(
            "sovereign tui requires an interactive terminal (TTY)".to_owned(),
        ));
    }

    let caps = TerminalCapabilities::detect();
    let prefs_path = TerminalPrefs::path_for(&cfg.data_dir);
    let prefs = TerminalPrefs::load(&prefs_path);

    let theme = if opts.theme_explicit {
        opts.theme
    } else {
        match prefs.theme {
            TerminalTheme::Obsidian | TerminalTheme::Slate => ThemeId::Dark,
            TerminalTheme::Light => ThemeId::Light,
            TerminalTheme::HighContrast => ThemeId::HighContrast,
        }
    };
    let still = opts.reduced_motion || prefs.motion == MotionMode::Reduced;
    let color_mode = ColorMode::detect(opts.no_color || !caps.color);
    let ascii = opts.no_unicode || !caps.unicode;
    let face_set = match prefs.faces {
        FacePref::Auto => default_faces(&|k| std::env::var(k).ok()),
        FacePref::Smooth => FaceSet::Smooth,
        FacePref::Simple => FaceSet::Simple,
        FacePref::Initials => FaceSet::Initials,
    };

    let mut state = DeskState::new(theme, color_mode, ascii, still, face_set);
    state.mouse = prefs.mouse;
    state.data.bell_on_approval = opts.bell_on_approval;
    state.data.dry_run = opts.dry_run;
    state.data.last_seen = prefs.last_seen_at.clone();
    state.who = opts
        .bot
        .clone()
        .filter(|b| !b.trim().is_empty())
        .or_else(|| {
            let b = prefs.last_bot.trim();
            (!b.is_empty()).then(|| b.to_owned())
        })
        .unwrap_or_else(|| "lead".to_owned());

    // Install panic hook that restores terminal before printing the panic.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));

    enable_raw_mode().map_err(|e| SovereignError::Io(format!("failed to enable raw mode: {e}")))?;
    let terminal_guard = TerminalGuard;

    {
        let mut out = io::stdout();
        let enter_res = {
            #[cfg(not(windows))]
            {
                crossterm::execute!(
                    out,
                    EnterAlternateScreen,
                    crossterm::event::EnableBracketedPaste
                )
            }
            #[cfg(windows)]
            {
                crossterm::execute!(out, EnterAlternateScreen)
            }
        };
        if let Err(err) = enter_res {
            drop(terminal_guard);
            return Err(SovereignError::Io(format!(
                "failed to enter alternate screen: {err}"
            )));
        }
    }
    set_mouse_capture(state.mouse);

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(err) => {
            drop(terminal_guard);
            return Err(SovereignError::Io(format!(
                "failed to create terminal: {err}"
            )));
        }
    };
    let _ = terminal.hide_cursor();

    let started = Instant::now();
    state.now = 0.0;
    state.life.woke = 0.0;

    // First paint before connecting so the user sees the app within 200 ms.
    if let Ok(area) = terminal.size() {
        let canvas = render(&mut state, i32::from(area.width), i32::from(area.height));
        let _ = crossterm::execute!(io::stdout(), BeginSynchronizedUpdate);
        let _ = terminal.draw(|frame| {
            let area = frame.area();
            canvas.flush(frame.buffer_mut(), area);
        });
        let _ = crossterm::execute!(io::stdout(), EndSynchronizedUpdate);
        state.last_canvas = Some(canvas);
    }

    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<ShellInput>();
    spawn_reader(input_tx);

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<Msg>();
    let (conn_tx, mut conn_rx) = mpsc::unbounded_channel::<(
        Option<Ctx>,
        Option<crate::daemon_client::ConnectedDaemon>,
        Result<(String, bool), String>,
    )>();

    let cfg_conn = cfg.clone();
    let msg_tx_conn = msg_tx.clone();
    let prefs_conn = prefs_path.clone();
    let conn_opts = ConnectionOptions {
        url: opts.base_url.clone(),
        token: opts.token.clone(),
        port: opts.port,
        connect_only: opts.connect_only,
    };
    tokio::spawn(async move {
        match connect_or_start(&cfg_conn, &conn_opts).await {
            Ok(connected) => {
                let base_url = connected.client.base_url().to_owned();
                let local = is_loopback_url(&base_url);
                let ctx = Ctx::new(connected.client.clone(), msg_tx_conn, prefs_conn);
                let _ = conn_tx.send((Some(ctx), Some(connected), Ok((base_url, local))));
            }
            Err(err) => {
                let _ = conn_tx.send((None, None, Err(err.to_string())));
            }
        }
    });

    let mut ctx: Option<Ctx> = None;
    let mut embedded = None;
    let mut last_fast = Instant::now();
    let mut last_slow = Instant::now();
    let mut fast_in_flight = false;
    let mut slow_in_flight = false;
    let mut last_mouse = state.mouse;
    let mut dirty = false;
    let mut result: sovereign_types::Result<()> = Ok(());

    'outer: loop {
        state.now = started.elapsed().as_secs_f64();
        if last_mouse != state.mouse {
            set_mouse_capture(state.mouse);
            last_mouse = state.mouse;
        }
        if dirty {
            match terminal.size() {
                Ok(area) => {
                    let canvas = render(&mut state, i32::from(area.width), i32::from(area.height));
                    let _ = crossterm::execute!(io::stdout(), BeginSynchronizedUpdate);
                    let draw_res = terminal.draw(|frame| {
                        let area = frame.area();
                        canvas.flush(frame.buffer_mut(), area);
                    });
                    let _ = crossterm::execute!(io::stdout(), EndSynchronizedUpdate);
                    state.last_canvas = Some(canvas);
                    if let Err(err) = draw_res {
                        result = Err(SovereignError::Io(format!("draw failed: {err}")));
                        break 'outer;
                    }
                }
                Err(err) => {
                    result = Err(SovereignError::Io(format!("terminal size failed: {err}")));
                    break 'outer;
                }
            }
            dirty = false;
        }

        if state.quit {
            break 'outer;
        }

        let wait = Duration::from_millis(next_frame_ms(&state));
        tokio::select! {
            biased;
            maybe_in = input_rx.recv() => {
                let Some(ev) = maybe_in else { break 'outer; };
                state.now = started.elapsed().as_secs_f64();
                let fx = handle_shell_input(&mut state, ev);
                dispatch_fx(fx, &ctx, &state);
                while let Ok(ev) = input_rx.try_recv() {
                    let fx = handle_shell_input(&mut state, ev);
                    dispatch_fx(fx, &ctx, &state);
                }
                dirty = true;
            }
            maybe_conn = conn_rx.recv(), if ctx.is_none() => {
                if let Some((new_ctx, connected, res)) = maybe_conn {
                    state.now = started.elapsed().as_secs_f64();
                    ctx = new_ctx;
                    embedded = connected.and_then(|c| c.embedded);
                    let fx = match res {
                        Ok((base_url, local)) => state.apply_msg(Msg::Core(CoreMsg::Connected { base_url, local })),
                        Err(reason) => state.apply_msg(Msg::Core(CoreMsg::ConnectFailed(reason))),
                    };
                    dispatch_fx(fx, &ctx, &state);
                    last_fast = Instant::now();
                    last_slow = Instant::now();
                    dirty = true;
                }
            }
            maybe_msg = msg_rx.recv() => {
                let Some(msg) = maybe_msg else { break 'outer; };
                state.now = started.elapsed().as_secs_f64();
                if matches!(msg, Msg::Core(CoreMsg::Fast(_))) {
                    fast_in_flight = false;
                    last_fast = Instant::now();
                } else if matches!(msg, Msg::Core(CoreMsg::Slow(_))) {
                    slow_in_flight = false;
                    last_slow = Instant::now();
                }
                let fx = state.apply_msg(msg);
                dispatch_fx(fx, &ctx, &state);
                while let Ok(msg) = msg_rx.try_recv() {
                    if matches!(msg, Msg::Core(CoreMsg::Fast(_))) {
                        fast_in_flight = false;
                        last_fast = Instant::now();
                    } else if matches!(msg, Msg::Core(CoreMsg::Slow(_))) {
                        slow_in_flight = false;
                        last_slow = Instant::now();
                    }
                    let fx = state.apply_msg(msg);
                    dispatch_fx(fx, &ctx, &state);
                }
                dirty = true;
            }
            _ = tokio::time::sleep(wait) => {
                state.now = started.elapsed().as_secs_f64();
                if state.room == Room::Team && !state.still {
                    rooms::team::tick_reveal(&mut state);
                }
                if let Some(ref active_ctx) = ctx {
                    if !fast_in_flight && last_fast.elapsed() >= FAST_POLL_INTERVAL {
                        fast_in_flight = true;
                        net::run(Fx::Core(CoreFx::Refresh), active_ctx);
                        let room_fx = match state.room {
                            Room::Home => rooms::home::poll(&mut state),
                            Room::Team => rooms::team::poll(&mut state),
                            Room::Code => rooms::code::poll(&mut state),
                            Room::Inbox => rooms::inbox::poll(&mut state),
                            Room::Routines => rooms::routines::poll(&mut state),
                            Room::Library => rooms::library::poll(&mut state),
                            Room::System => rooms::system::poll(&mut state),
                        };
                        dispatch_fx(room_fx, &ctx, &state);
                        dispatch_fx(dive::poll(&mut state), &ctx, &state);
                    }
                    if !slow_in_flight && last_slow.elapsed() >= SLOW_POLL_INTERVAL {
                        slow_in_flight = true;
                        net::run(Fx::Core(CoreFx::RefreshSlow), active_ctx);
                    }
                }
                dirty = true;
            }
        }
    }

    // Close any open Code PTY cleanly on exit.
    if let (Some(active_ctx), Some(sid), Some(pty_id)) = (
        ctx.as_ref(),
        state.code.session_id.as_deref(),
        state.code.pty.pty_id.as_deref(),
    ) {
        let _ = active_ctx.client.close_code_pty(sid, pty_id).await;
    }

    // Save last_bot and last_seen_at on quit.
    let last_bot = state.who.clone();
    let seen = now_rfc3339();
    let _ = TerminalPrefs::update_with_atomic(&prefs_path, |p| {
        p.last_bot = last_bot;
        p.last_seen_at = Some(seen);
    });

    drop(terminal_guard);
    if let Some(daemon) = embedded.take() {
        daemon.shutdown().await;
    }
    result
}

fn handle_shell_input(state: &mut DeskState, ev: ShellInput) -> Vec<Fx> {
    match ev {
        ShellInput::Key(k_ev) => match key_from(&k_ev) {
            Some(k) => input::key(state, k),
            None => Vec::new(),
        },
        ShellInput::Paste(text) => input::paste_fx(state, &text),
        ShellInput::Mouse(mouse) => match mouse.kind {
            MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                input::click(state, i32::from(mouse.column), i32::from(mouse.row))
            }
            MouseEventKind::ScrollUp => input::wheel(state, -1),
            MouseEventKind::ScrollDown => input::wheel(state, 1),
            _ => Vec::new(),
        },
        ShellInput::Resize => Vec::new(),
    }
}
