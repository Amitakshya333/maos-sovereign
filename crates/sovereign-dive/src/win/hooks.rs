// Copyright (c) 2026 Freefall contributors
// Licensed under the MIT License (https://opensource.org/licenses/MIT).
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/hooks.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/win/monitor.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/core/src/safety.rs

//! Low-level keyboard and mouse kill-switch hooks on a dedicated Win32 thread.
//!
//! Installs `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on a dedicated thread running its
//! own message loop. Every event is forwarded untouched (`CallNextHookEx`).
//! Events stamped with [`DIVE_TAG`] in `dwExtraInfo` are ignored so Dive's own
//! `SendInput` never trips takeover or double-Esc.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
};

/// Tag stamped in `dwExtraInfo` of every `SendInput` record emitted by Dive.
pub const DIVE_TAG: usize = 0x05C7_D1FE;

pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const VK_ESCAPE: u32 = 0x1B;

/// Minimum pointer displacement within the 250 ms move window that counts as a
/// deliberate user takeover (single jump move).
const MOVE_PAUSE_DISTANCE_PX: i64 = 10;
const MOVE_WINDOW_S: f64 = 0.25;
const MOVE_PAUSE_COUNT: usize = 3;

/// Interpretation of a `GetMessageW` return value.
/// Treating `-1` as a truthy message spins forever; treat it as [`Pumped::Failed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    Message,
    Quit,
    Failed,
}

pub fn pumped(get_message: i32) -> Pumped {
    match get_message {
        0 => Pumped::Quit,
        -1 => Pumped::Failed,
        _ => Pumped::Message,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEventKind {
    KeyDown { escape: bool },
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove { x: i32, y: i32 },
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserEvent {
    pub kind: UserEventKind,
    pub tag: usize,
    pub t: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    Pause,
    KillAll,
}

/// Convert `KBDLLHOOKSTRUCT` fields into a [`UserEvent`].
pub fn keyboard(wparam: u32, vk: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => UserEventKind::KeyDown {
            escape: vk == VK_ESCAPE,
        },
        WM_KEYUP | WM_SYSKEYUP => UserEventKind::KeyUp,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra,
        t,
    })
}

/// Convert `MSLLHOOKSTRUCT` fields into a [`UserEvent`].
pub fn mouse(wparam: u32, x: i32, y: i32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_MOUSEMOVE => UserEventKind::MouseMove { x, y },
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            UserEventKind::MouseDown
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => UserEventKind::MouseUp,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => UserEventKind::Scroll,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra,
        t,
    })
}

/// Returns `true` for untagged user actions that interrupt Drive typing immediately.
/// Releases and Dive's own tagged events are excluded.
pub fn counts_as_user_input(e: &UserEvent) -> bool {
    e.tag != DIVE_TAG
        && matches!(
            e.kind,
            UserEventKind::KeyDown { .. }
                | UserEventKind::MouseDown
                | UserEventKind::Scroll
                | UserEventKind::MouseMove { .. }
        )
}

/// Synthetic double-Esc emitted when the hook thread dies (fail-safe stop).
pub fn hooks_lost(t: f64) -> [UserEvent; 2] {
    let esc = |ts| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t: ts,
    };
    [esc(t), esc(t + 0.01)]
}

#[derive(Debug, Clone)]
pub struct KillSwitch {
    window_s: f64,
    last_escape: Option<f64>,
    reason: Option<String>,
}

impl Default for KillSwitch {
    fn default() -> Self {
        Self::new()
    }
}

impl KillSwitch {
    pub fn new() -> Self {
        Self {
            window_s: 1.0,
            last_escape: None,
            reason: None,
        }
    }

    pub fn stopped(&self) -> bool {
        self.reason.is_some()
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Returns `true` when this Esc is the second within `1.0 s`.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if let Some(last) = self.last_escape {
            if (0.0..=self.window_s).contains(&(t - last)) {
                self.trigger("esc_twice");
                self.last_escape = None;
                return true;
            }
        }
        self.last_escape = Some(t);
        false
    }

    pub fn trigger(&mut self, why: &str) {
        if self.reason.is_none() {
            self.reason = Some(why.to_owned());
        }
    }

    pub fn reset(&mut self) {
        self.last_escape = None;
        self.reason = None;
    }
}

/// Pure event arbiter separating Dive-tagged input from real user actions.
#[derive(Debug, Default)]
pub struct InputArbiter {
    pub kill: KillSwitch,
    paused: bool,
    moves: Vec<(f64, i32, i32)>,
}

impl InputArbiter {
    pub fn new() -> Self {
        Self {
            kill: KillSwitch::new(),
            paused: false,
            moves: Vec::new(),
        }
    }

    pub fn observe(&mut self, e: UserEvent, drive_active: bool) -> Decision {
        if e.tag == DIVE_TAG {
            return Decision::Ignore;
        }
        if let UserEventKind::KeyDown { escape: true } = e.kind {
            if self.kill.on_escape(e.t) {
                return Decision::KillAll;
            }
            if drive_active {
                self.paused = true;
                return Decision::Pause;
            }
            return Decision::Ignore;
        }
        if !drive_active {
            return Decision::Ignore;
        }
        match e.kind {
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll => {
                self.paused = true;
                Decision::Pause
            }
            UserEventKind::MouseMove { x, y } => {
                self.moves.retain(|(t, _, _)| e.t - *t <= MOVE_WINDOW_S);
                self.moves.push((e.t, x, y));
                let displaced = self.moves.first().is_some_and(|(_, sx, sy)| {
                    let dx = (x as i64 - *sx as i64).abs();
                    let dy = (y as i64 - *sy as i64).abs();
                    dx >= MOVE_PAUSE_DISTANCE_PX || dy >= MOVE_PAUSE_DISTANCE_PX
                });
                if self.moves.len() >= MOVE_PAUSE_COUNT || displaced {
                    self.paused = true;
                    Decision::Pause
                } else {
                    Decision::Ignore
                }
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
        }
    }

    pub fn stopped(&self) -> bool {
        self.kill.stopped()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn stop_reason(&self) -> Option<&str> {
        self.kill.reason()
    }

    pub fn resume(&mut self) {
        self.paused = false;
        self.moves.clear();
    }

    pub fn reset(&mut self) {
        self.kill.reset();
        self.paused = false;
        self.moves.clear();
    }
}

type TriggerCallback = Arc<dyn Fn(&str) + Send + Sync>;

struct GlobalState {
    sink: Option<Sender<UserEvent>>,
    arbiter: InputArbiter,
    on_stop: Option<TriggerCallback>,
    on_pause: Option<TriggerCallback>,
}

impl Default for GlobalState {
    fn default() -> Self {
        Self {
            sink: None,
            arbiter: InputArbiter::new(),
            on_stop: None,
            on_pause: None,
        }
    }
}

static STATE: OnceLock<Mutex<GlobalState>> = OnceLock::new();
static CLOCK: OnceLock<Instant> = OnceLock::new();
static DRIVE_ACTIVE: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_LOST: AtomicBool = AtomicBool::new(false);
static EXPECTED_QUIT: AtomicBool = AtomicBool::new(false);
static USER_INPUT: AtomicU64 = AtomicU64::new(0);
static ACTIVE_MONITOR: Mutex<Option<()>> = Mutex::new(None);

fn state() -> &'static Mutex<GlobalState> {
    STATE.get_or_init(|| Mutex::new(GlobalState::default()))
}

fn now_secs() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Monotonic count of untagged user input events seen since hook start.
/// Returns `u64::MAX` once hooks are lost or the kill switch stopped the run,
/// causing [`super::input::TypingWatch`] to abort within one 15 ms gap.
pub fn user_input_count() -> u64 {
    if HOOK_LOST.load(Ordering::SeqCst) || STOPPED.load(Ordering::SeqCst) {
        return u64::MAX;
    }
    USER_INPUT.load(Ordering::SeqCst)
}

pub fn is_stopped_global() -> bool {
    STOPPED.load(Ordering::SeqCst) || HOOK_LOST.load(Ordering::SeqCst)
}

pub fn is_paused_global() -> bool {
    PAUSED.load(Ordering::SeqCst)
}

fn trigger_hook_lost() {
    HOOK_LOST.store(true, Ordering::SeqCst);
    STOPPED.store(true, Ordering::SeqCst);
    let callback = if let Ok(mut guard) = state().lock() {
        for ev in hooks_lost(now_secs()) {
            let _ = guard.arbiter.observe(ev, DRIVE_ACTIVE.load(Ordering::SeqCst));
            if let Some(tx) = guard.sink.as_ref() {
                let _ = tx.send(ev);
            }
        }
        guard.arbiter.kill.trigger("hook_dead");
        // Overwrite generic esc_twice reason if kill wasn't triggered earlier.
        guard.arbiter.kill.reason = Some("hook_dead".to_owned());
        guard.on_stop.clone()
    } else {
        None
    };
    if let Some(cb) = callback {
        cb("hook_dead");
    }
}

fn forward(event: Option<UserEvent>) {
    let Some(ev) = event else {
        return;
    };
    let drive_active = DRIVE_ACTIVE.load(Ordering::SeqCst);
    let mut stop_cb: Option<TriggerCallback> = None;
    let mut pause_cb: Option<TriggerCallback> = None;
    let mut stop_reason: Option<String> = None;

    if let Ok(mut guard) = state().lock() {
        let decision = guard.arbiter.observe(ev, drive_active);
        if let Some(tx) = guard.sink.as_ref() {
            let _ = tx.send(ev);
        }
        match decision {
            Decision::KillAll => {
                STOPPED.store(true, Ordering::SeqCst);
                stop_reason = Some(
                    guard
                        .arbiter
                        .stop_reason()
                        .unwrap_or("esc_twice")
                        .to_owned(),
                );
                stop_cb = guard.on_stop.clone();
                if counts_as_user_input(&ev) {
                    USER_INPUT.fetch_add(1, Ordering::SeqCst);
                }
            }
            Decision::Pause => {
                PAUSED.store(true, Ordering::SeqCst);
                pause_cb = guard.on_pause.clone();
                if counts_as_user_input(&ev) {
                    USER_INPUT.fetch_add(1, Ordering::SeqCst);
                }
            }
            Decision::Ignore => {
                if drive_active && counts_as_user_input(&ev) && !matches!(ev.kind, UserEventKind::MouseMove { .. }) {
                    USER_INPUT.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    } else if counts_as_user_input(&ev) {
        USER_INPUT.fetch_add(1, Ordering::SeqCst);
    }

    if let Some(cb) = stop_cb {
        cb(stop_reason.as_deref().unwrap_or("esc_twice"));
    } else if let Some(cb) = pause_cb {
        cb("user_takeover");
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: For HC_ACTION, lparam points to a valid KBDLLHOOKSTRUCT for the call.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        forward(keyboard(wparam.0 as u32, k.vkCode, k.dwExtraInfo, now_secs()));
    }
    // SAFETY: Always pass input through untouched; never swallow user events.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: For HC_ACTION, lparam points to a valid MSLLHOOKSTRUCT for the call.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        forward(mouse(
            wparam.0 as u32,
            m.pt.x,
            m.pt.y,
            m.dwExtraInfo,
            now_secs(),
        ));
    }
    // SAFETY: Always pass input through untouched.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

struct HookDeathGuard;

impl Drop for HookDeathGuard {
    fn drop(&mut self) {
        if !EXPECTED_QUIT.load(Ordering::SeqCst) {
            trigger_hook_lost();
        }
    }
}

/// Active low-level keyboard/mouse hook monitor running on a dedicated thread.
///
/// Only one monitor may be installed per process. Dropping stops the hook
/// thread cleanly and unhooks both hooks.
pub struct HookMonitor {
    rx: Mutex<Receiver<UserEvent>>,
    thread_id: u32,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl HookMonitor {
    pub fn start() -> Result<Self, String> {
        let mut active = ACTIVE_MONITOR
            .lock()
            .map_err(|_| "hooks: monitor lock poisoned".to_owned())?;
        if active.is_some() {
            return Err("hooks: monitor already running in this process".to_owned());
        }

        let (tx, rx) = channel();
        {
            let mut guard = state()
                .lock()
                .map_err(|_| "hooks: state lock poisoned".to_owned())?;
            guard.sink = Some(tx);
            guard.arbiter.reset();
            guard.on_stop = None;
            guard.on_pause = None;
        }
        DRIVE_ACTIVE.store(false, Ordering::SeqCst);
        STOPPED.store(false, Ordering::SeqCst);
        PAUSED.store(false, Ordering::SeqCst);
        HOOK_LOST.store(false, Ordering::SeqCst);
        EXPECTED_QUIT.store(false, Ordering::SeqCst);
        USER_INPUT.store(0, Ordering::SeqCst);
        now_secs();

        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        let join = std::thread::Builder::new()
            .name("maos-dive-hooks".into())
            .spawn(move || {
                // SAFETY: Both hooks are installed, pumped, and unhooked on this single thread.
                unsafe {
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
                    let (kb, ms) = match (kb, ms) {
                        (Ok(kb), Ok(ms)) => (kb, ms),
                        (kb, ms) => {
                            if let Ok(h) = kb {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            if let Ok(h) = ms {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            let _ = ready_tx
                                .send(Err("hooks: failed to install WH_KEYBOARD_LL/WH_MOUSE_LL".into()));
                            return;
                        }
                    };
                    let _death_guard = HookDeathGuard;
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    loop {
                        match pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                            Pumped::Message => {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            Pumped::Quit => break,
                            Pumped::Failed => {
                                trigger_hook_lost();
                                break;
                            }
                        }
                    }
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                }
            })
            .map_err(|e| format!("hooks: failed to spawn thread: {e}"))?;

        let thread_id = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(tid)) => tid,
            Ok(Err(err)) => {
                EXPECTED_QUIT.store(true, Ordering::SeqCst);
                let _ = join.join();
                return Err(err);
            }
            Err(_) => {
                EXPECTED_QUIT.store(true, Ordering::SeqCst);
                return Err("hooks: thread startup timed out".into());
            }
        };

        *active = Some(());
        Ok(Self {
            rx: Mutex::new(rx),
            thread_id,
            join: Mutex::new(Some(join)),
        })
    }

    pub fn set_on_stop(&self, cb: TriggerCallback) {
        if let Ok(mut guard) = state().lock() {
            guard.on_stop = Some(cb);
        }
    }

    pub fn set_on_pause(&self, cb: TriggerCallback) {
        if let Ok(mut guard) = state().lock() {
            guard.on_pause = Some(cb);
        }
    }

    pub fn set_drive_active(&self, active: bool) {
        DRIVE_ACTIVE.store(active, Ordering::SeqCst);
    }

    pub fn is_stopped(&self) -> bool {
        is_stopped_global()
    }

    pub fn is_paused(&self) -> bool {
        is_paused_global()
    }

    pub fn stop_reason(&self) -> Option<String> {
        state()
            .lock()
            .ok()
            .and_then(|g| g.arbiter.stop_reason().map(str::to_owned))
            .or_else(|| HOOK_LOST.load(Ordering::SeqCst).then(|| "hook_dead".to_owned()))
    }

    pub fn resume_after_pause(&self) {
        PAUSED.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = state().lock() {
            guard.arbiter.resume();
        }
    }

    pub fn reset_for_new_run(&self) {
        STOPPED.store(false, Ordering::SeqCst);
        PAUSED.store(false, Ordering::SeqCst);
        DRIVE_ACTIVE.store(false, Ordering::SeqCst);
        USER_INPUT.store(0, Ordering::SeqCst);
        if let Ok(mut guard) = state().lock() {
            guard.arbiter.reset();
        }
        let _ = self.drain();
    }

    pub fn drain(&self) -> Vec<UserEvent> {
        let mut events = if let Ok(rx) = self.rx.lock() {
            rx.try_iter().collect()
        } else {
            Vec::new()
        };
        if HOOK_LOST.load(Ordering::SeqCst) {
            events.extend(hooks_lost(now_secs()));
        }
        events
    }

    /// Force-terminates the hook thread without setting `expected_quit` so
    /// tests can verify the fail-safe `hook_dead` stop path against a real thread.
    #[cfg(test)]
    pub fn simulate_unexpected_quit_for_test(&self) {
        // SAFETY: Posts WM_QUIT to our own hook thread; EXPECTED_QUIT stays false so HookDeathGuard fires.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Ok(mut j) = self.join.lock() {
            if let Some(handle) = j.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for HookMonitor {
    fn drop(&mut self) {
        EXPECTED_QUIT.store(true, Ordering::SeqCst);
        DRIVE_ACTIVE.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = state().lock() {
            guard.sink = None;
            guard.on_stop = None;
            guard.on_pause = None;
        }
        // SAFETY: Ends the hook thread message loop cleanly so both hooks unhook.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Ok(mut j) = self.join.lock() {
            if let Some(handle) = j.take() {
                let _ = handle.join();
            }
        }
        if let Ok(mut active) = ACTIVE_MONITOR.lock() {
            *active = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_twice_within_one_second_kills_and_tagged_is_ignored() {
        let mut arb = InputArbiter::new();
        let esc = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, 0, t).unwrap();
        assert_eq!(arb.observe(esc(0.0), true), Decision::Pause);
        assert_eq!(arb.observe(esc(0.9), true), Decision::KillAll);
        assert!(arb.stopped());

        let mut slow = InputArbiter::new();
        assert_eq!(slow.observe(esc(0.0), false), Decision::Ignore);
        assert_eq!(slow.observe(esc(1.2), false), Decision::Ignore);
        assert_eq!(slow.observe(esc(2.0), false), Decision::KillAll);

        let mut tagged = InputArbiter::new();
        let ours = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, DIVE_TAG, t).unwrap();
        assert_eq!(tagged.observe(ours(0.0), true), Decision::Ignore);
        assert_eq!(tagged.observe(ours(0.1), true), Decision::Ignore);
        assert!(!tagged.stopped());
    }

    #[test]
    fn untagged_mouse_move_pauses_drive_and_tagged_move_is_ignored() {
        let mut arb = InputArbiter::new();
        let mv = |x, y, tag, t| mouse(WM_MOUSEMOVE, x, y, tag, t).unwrap();
        assert_eq!(arb.observe(mv(100, 100, DIVE_TAG, 0.0), true), Decision::Ignore);
        assert_eq!(arb.observe(mv(200, 200, DIVE_TAG, 0.05), true), Decision::Ignore);
        assert!(!arb.paused());
        assert_eq!(arb.observe(mv(100, 100, 0, 1.0), true), Decision::Ignore);
        assert_eq!(arb.observe(mv(124, 100, 0, 1.05), true), Decision::Pause);
        assert!(arb.paused());

        // Three small moves within 250 ms also pause Drive.
        let mut jitter = InputArbiter::new();
        assert_eq!(jitter.observe(mv(50, 50, 0, 1.0), true), Decision::Ignore);
        assert_eq!(jitter.observe(mv(52, 50, 0, 1.05), true), Decision::Ignore);
        assert_eq!(jitter.observe(mv(54, 50, 0, 1.10), true), Decision::Pause);
        assert!(jitter.paused());
    }

    #[test]
    fn hook_loop_failure_stops_instead_of_spinning() {
        assert_eq!(pumped(1), Pumped::Message);
        assert_eq!(pumped(0), Pumped::Quit);
        assert_eq!(pumped(-1), Pumped::Failed);

        let mut arb = InputArbiter::new();
        let decisions: Vec<Decision> = hooks_lost(5.0)
            .into_iter()
            .map(|e| arb.observe(e, false))
            .collect();
        assert_eq!(decisions.last(), Some(&Decision::KillAll));
        assert!(arb.stopped());
    }

    #[test]
    fn counts_user_input_excludes_tagged_and_key_ups() {
        assert!(counts_as_user_input(&keyboard(WM_KEYDOWN, 0x41, 0, 0.0).unwrap()));
        assert!(counts_as_user_input(&mouse(WM_LBUTTONDOWN, 0, 0, 0, 0.0).unwrap()));
        assert!(counts_as_user_input(&mouse(WM_MOUSEWHEEL, 0, 0, 0, 0.0).unwrap()));
        assert!(counts_as_user_input(&mouse(WM_MOUSEMOVE, 10, 10, 0, 0.0).unwrap()));
        assert!(!counts_as_user_input(&keyboard(WM_KEYDOWN, 0x41, DIVE_TAG, 0.0).unwrap()));
        assert!(!counts_as_user_input(&mouse(WM_MOUSEMOVE, 10, 10, DIVE_TAG, 0.0).unwrap()));
        assert!(!counts_as_user_input(&keyboard(WM_KEYUP, 0x41, 0, 0.0).unwrap()));
    }
}
