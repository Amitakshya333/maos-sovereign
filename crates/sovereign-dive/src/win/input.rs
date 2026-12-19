// Copyright (c) 2026 Freefall contributors
// Copyright (c) 2024 Andrew Ng
// Licensed under the MIT License (https://opensource.org/licenses/MIT).
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/win/input.rs
// ported from walidboulanouar/freefall@67d375713405aab12cea4bc5eadab121d822af71:clients/windows/src/keys.rs
// ported from andrewyng/openworker@5cc16c23c8dd9f196f26d341b825fac956fc9e7a:harness/examples/computer-tools/src/windows.rs

//! Drive-mode tagged `SendInput` with 15 ms per-character pacing, foreground
//! layout `VkKeyScanExW` lookup, modifier/button guards, foreground-root
//! checks, and release-what-you-pressed semantics.

use std::ffi::c_void;
use std::mem::size_of;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, SendInput, VkKeyScanExW, HKL, INPUT, INPUT_0,
    INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, MOUSEINPUT, MOUSE_EVENT_FLAGS,
    VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, WindowFromPoint,
    GA_ROOT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::hooks::{self, DIVE_TAG};
use crate::command::{ClickButton, ScrollDir};
use crate::types::{ActOutcome, Observation, Target};

/// Drive-mode pause between typed characters (Freefall #939).
pub const TYPE_GAP_MS: u64 = 15;
pub const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
pub const KEYEVENTF_KEYUP: u32 = 0x0002;
pub const KEYEVENTF_UNICODE: u32 = 0x0004;
pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const WHEEL_DELTA: i32 = 120;

pub const VK_LBUTTON: u16 = 0x01;
pub const VK_RBUTTON: u16 = 0x02;
pub const VK_MBUTTON: u16 = 0x04;
pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_ESCAPE: u16 = 0x1B;

/// Left/right Shift, Ctrl, Alt, Win plus mouse buttons: Dive refuses Drive input
/// whenever the user holds any of these (excluding keys Dive itself holds).
pub const GUARDED_VKS: [u16; 11] = [
    0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C, // Shift/Ctrl/Alt/Win L+R
    VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
];

const EXTENDED_VKS: [u16; 16] = [
    0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2E, 0x5B, 0x5C, 0xA3, 0xA5, 0xAD, 0xAE, 0xAF,
];

const NAMED_KEYS: &[(&str, u16)] = &[
    ("backspace", VK_BACK),
    ("back", VK_BACK),
    ("tab", VK_TAB),
    ("return", VK_RETURN),
    ("enter", VK_RETURN),
    ("capslock", 0x14),
    ("escape", VK_ESCAPE),
    ("esc", VK_ESCAPE),
    ("space", 0x20),
    ("pageup", 0x21),
    ("pgup", 0x21),
    ("pagedown", 0x22),
    ("pgdn", 0x22),
    ("end", 0x23),
    ("home", 0x24),
    ("left", 0x25),
    ("up", 0x26),
    ("right", 0x27),
    ("down", 0x28),
    ("delete", 0x2E),
    ("del", 0x2E),
    ("forwarddelete", 0x2E),
    ("win", 0x5B),
    ("super", 0x5B),
    ("cmd", 0x5B),
    ("rwin", 0x5C),
    ("shift", 0xA0),
    ("lshift", 0xA0),
    ("rshift", 0xA1),
    ("ctrl", 0xA2),
    ("control", 0xA2),
    ("lctrl", 0xA2),
    ("rctrl", 0xA3),
    ("alt", 0xA4),
    ("option", 0xA4),
    ("lalt", 0xA4),
    ("ralt", 0xA5),
    ("mute", 0xAD),
    ("volumedown", 0xAE),
    ("volumeup", 0xAF),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Mouse { dx: i32, dy: i32, data: i32, flags: u32 },
    Key { vk: u16, scan: u16, flags: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualScreen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vk {
    Code(u16),
    NeedsLayout(char),
}

pub fn resolve_key_name(key: &str) -> Result<Vk, String> {
    let k = key.trim().to_ascii_lowercase();
    if let Some((_, vk)) = NAMED_KEYS.iter().find(|(n, _)| *n == k) {
        return Ok(Vk::Code(*vk));
    }
    if let Some(n) = k.strip_prefix('f').and_then(|s| s.parse::<u16>().ok()) {
        if (1..=12).contains(&n) {
            return Ok(Vk::Code(0x70 + n - 1));
        }
    }
    let mut chars = k.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Ok(Vk::Code(c.to_ascii_uppercase() as u16)),
        (Some(c), None) => Ok(Vk::NeedsLayout(c)),
        _ => Err(format!("unsupported key '{key}'")),
    }
}

/// Convert a `VkKeyScanExW` result to a virtual-key code, refusing missing keys
/// or keys that require implicit modifiers on the foreground keyboard layout.
pub fn layout_vk(ch: char, scan: i16) -> Result<u16, String> {
    if scan == -1 {
        return Err(format!("key {ch:?} is not on the foreground keyboard layout"));
    }
    let [vk, shift] = (scan as u16).to_le_bytes();
    if shift & 0x07 != 0 {
        return Err(format!(
            "key {ch:?} requires a modifier on the foreground layout; use type"
        ));
    }
    Ok(vk as u16)
}

/// Convert a virtual-screen pixel coordinate into `SendInput`'s `0..65535` space.
pub fn absolute_coord(pixel: i32, origin: i32, size: i32) -> Result<i32, String> {
    let rel = pixel as i64 - origin as i64;
    if !(0 < size && size <= 65_536 && 0 <= rel && rel < size as i64) {
        return Err(format!(
            "pointer coordinate {pixel} outside virtual screen [{origin}, {})",
            origin as i64 + size as i64
        ));
    }
    Ok((((rel as f64 + 0.5) * 65_536.0 / size as f64) - 0.5).ceil() as i32)
}

/// Refuse Drive input when the user holds any modifier key or mouse button
/// (skipping virtual keys that Dive itself holds).
pub fn modifier_and_button_guard(
    is_down: &dyn Fn(u16) -> bool,
    agent_holds: &[u16],
) -> Result<(), String> {
    for vk in GUARDED_VKS {
        if !agent_holds.contains(&vk) && is_down(vk) {
            return Err(format!(
                "user holds key/button vk=0x{vk:02X}; release input before Drive acts"
            ));
        }
    }
    Ok(())
}

/// Compute release records for only the down keys/buttons present in `prefix`
/// (in reverse order), ignoring keys that were already released.
pub fn release_records_for_prefix(prefix: &[Record]) -> Vec<Record> {
    let mut down: Vec<Record> = Vec::new();
    for rec in prefix {
        match *rec {
            Record::Key { vk, scan, flags } if flags & KEYEVENTF_KEYUP == 0 => {
                down.push(Record::Key { vk, scan, flags });
            }
            Record::Key { vk, scan, .. } => {
                down.retain(|d| !matches!(*d, Record::Key { vk: v, scan: s, .. } if v == vk && s == scan));
            }
            Record::Mouse { flags, .. } => {
                for (dn, up) in [
                    (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                    (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                ] {
                    if flags & dn != 0 {
                        down.push(Record::Mouse {
                            dx: 0,
                            dy: 0,
                            data: 0,
                            flags: up,
                        });
                    }
                    if flags & up != 0 {
                        down.retain(|d| !matches!(*d, Record::Mouse { flags: f, .. } if f == up));
                    }
                }
            }
        }
    }
    down.into_iter()
        .rev()
        .map(|r| match r {
            Record::Key { vk, scan, flags } => Record::Key {
                vk,
                scan,
                flags: flags | KEYEVENTF_KEYUP,
            },
            other => other,
        })
        .collect()
}

fn describe_record(rec: &Record) -> String {
    match *rec {
        Record::Key { scan, flags, .. } if flags & KEYEVENTF_UNICODE != 0 => {
            format!("unicode:0x{scan:04x}")
        }
        Record::Key { vk, .. } => format!("vk:0x{vk:02x}"),
        Record::Mouse { flags, .. } if flags & MOUSEEVENTF_RIGHTUP != 0 => "mouse_right".into(),
        Record::Mouse { .. } => "mouse_left".into(),
    }
}

/// On partial `SendInput` dispatch, release ONLY what was pressed in the sent
/// prefix and return [`ActOutcome::OutcomeUnknown`] without retrying.
pub fn partial_send_outcome(
    records: &[Record],
    sent: usize,
    send_release: &mut dyn FnMut(&[Record]) -> usize,
) -> ActOutcome {
    let clamped = sent.min(records.len());
    let releases = release_records_for_prefix(&records[..clamped]);
    let released_keys: Vec<String> = releases.iter().map(describe_record).collect();
    if !releases.is_empty() {
        let _ = send_release(&releases);
    }
    ActOutcome::OutcomeUnknown {
        released_keys,
        reason: format!(
            "SendInput accepted {clamped}/{} records (UIPI or secure desktop); not retried",
            records.len()
        ),
    }
}

/// Checks whether any of `vks` are currently pressed according to `GetAsyncKeyState`.
pub fn any_key_or_button_held(vks: &[u16]) -> bool {
    // SAFETY: GetAsyncKeyState is a pure read.
    vks.iter()
        .any(|vk| unsafe { GetAsyncKeyState(*vk as i32) } < 0)
}

fn to_win32_input(rec: &Record) -> INPUT {
    match *rec {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: DIVE_TAG,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: DIVE_TAG,
                },
            },
        },
    }
}

fn send_tagged(records: &[Record]) -> usize {
    if records.is_empty() {
        return 0;
    }
    let inputs: Vec<INPUT> = records.iter().map(to_win32_input).collect();
    // SAFETY: Every INPUT record is fully initialized with DIVE_TAG in dwExtraInfo.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

fn virtual_screen_and_layout() -> (VirtualScreen, HKL) {
    // SAFETY: Pure Win32 queries.
    unsafe {
        let screen = VirtualScreen {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        };
        let fg = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(fg, None);
        let layout = GetKeyboardLayout(tid);
        (screen, layout)
    }
}

fn foreground_root_hwnd() -> usize {
    // SAFETY: Pure Win32 queries.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return 0;
        }
        let root = GetAncestor(fg, GA_ROOT);
        root.0 as usize
    }
}

fn window_root_at_point(x: i32, y: i32) -> usize {
    // SAFETY: Pure Win32 queries.
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.0.is_null() {
            return 0;
        }
        GetAncestor(h, GA_ROOT).0 as usize
    }
}

fn lookup_on_layout(layout: HKL, ch: char) -> Result<u16, String> {
    let mut units = [0u16; 2];
    let encoded = ch.encode_utf16(&mut units);
    if encoded.len() != 1 {
        return Err(format!("key {ch:?} is not a single UTF-16 code unit"));
    }
    // SAFETY: Pure lookup against foreground keyboard layout HKL.
    let scan = unsafe { VkKeyScanExW(encoded[0], layout) };
    layout_vk(ch, scan)
}

fn check_target_foreground(target: Target) -> Result<(), ActOutcome> {
    let fg = foreground_root_hwnd();
    if fg != target.hwnd {
        return Err(ActOutcome::StaleTarget {
            reason: format!(
                "foreground root window changed (expected 0x{:x}, got 0x{fg:x})",
                target.hwnd
            ),
        });
    }
    Ok(())
}

fn check_user_not_holding(agent_holds: &[u16]) -> Result<(), ActOutcome> {
    // SAFETY: GetAsyncKeyState is a pure read.
    modifier_and_button_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, agent_holds)
        .map_err(|reason| ActOutcome::Refused {
            code: "user_input_active".to_owned(),
            reason,
        })
}

fn char_records(ch: char) -> Vec<Record> {
    match ch {
        '\n' | '\r' => vec![
            Record::Key {
                vk: VK_RETURN,
                scan: 0,
                flags: 0,
            },
            Record::Key {
                vk: VK_RETURN,
                scan: 0,
                flags: KEYEVENTF_KEYUP,
            },
        ],
        '\t' => vec![
            Record::Key {
                vk: VK_TAB,
                scan: 0,
                flags: 0,
            },
            Record::Key {
                vk: VK_TAB,
                scan: 0,
                flags: KEYEVENTF_KEYUP,
            },
        ],
        other => {
            let mut buf = [0u16; 2];
            let mut recs = Vec::with_capacity(4);
            for unit in other.encode_utf16(&mut buf).iter().copied() {
                recs.push(Record::Key {
                    vk: 0,
                    scan: unit,
                    flags: KEYEVENTF_UNICODE,
                });
                recs.push(Record::Key {
                    vk: 0,
                    scan: unit,
                    flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                });
            }
            recs
        }
    }
}

/// Drive-mode Win32 input injector that tracks every key/button Dive presses.
#[derive(Default)]
pub struct WinInput {
    held: Vec<Record>,
    held_layout: Option<isize>,
}

impl WinInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn held_vks(&self) -> Vec<u16> {
        self.held
            .iter()
            .filter_map(|r| match *r {
                Record::Key { vk, flags, .. } if vk != 0 && flags & KEYEVENTF_KEYUP == 0 => {
                    Some(vk)
                }
                _ => None,
            })
            .collect()
    }

    /// Release only the keys and buttons that Dive itself pressed.
    pub fn release_all(&mut self) -> Vec<String> {
        if self.held.is_empty() {
            self.held_layout = None;
            return Vec::new();
        }
        let releases = release_records_for_prefix(&self.held);
        let names: Vec<String> = releases.iter().map(describe_record).collect();
        self.held.clear();
        self.held_layout = None;
        if !releases.is_empty() {
            let _ = send_tagged(&releases);
        }
        names
    }

    pub fn click(
        &mut self,
        obs: &Observation,
        fx: i32,
        fy: i32,
        button: ClickButton,
        double: bool,
    ) -> ActOutcome {
        if fx < 0 || fy < 0 || fx >= obs.frame_width as i32 || fy >= obs.frame_height as i32 {
            return ActOutcome::Refused {
                code: "invalid_coordinates".to_owned(),
                reason: format!("click ({fx},{fy}) outside frame {}x{}", obs.frame_width, obs.frame_height),
            };
        }
        if let Err(out) = check_user_not_holding(&self.held_vks()) {
            return out;
        }
        if let Err(out) = check_target_foreground(obs.target) {
            return out;
        }
        let (px, py) = obs.frame_to_physical(fx, fy);
        let hit_root = window_root_at_point(px, py);
        if hit_root != obs.target.hwnd {
            return ActOutcome::StaleTarget {
                reason: format!(
                    "point ({px},{py}) hits window 0x{hit_root:x}, not target 0x{:x}",
                    obs.target.hwnd
                ),
            };
        }
        let (screen, _) = virtual_screen_and_layout();
        let dx = match absolute_coord(px, screen.x, screen.w) {
            Ok(v) => v,
            Err(reason) => {
                return ActOutcome::Refused {
                    code: "invalid_coordinates".to_owned(),
                    reason,
                };
            }
        };
        let dy = match absolute_coord(py, screen.y, screen.h) {
            Ok(v) => v,
            Err(reason) => {
                return ActOutcome::Refused {
                    code: "invalid_coordinates".to_owned(),
                    reason,
                };
            }
        };
        let (dn, up) = match button {
            ClickButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            ClickButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        };
        let mut records = vec![Record::Mouse {
            dx,
            dy,
            data: 0,
            flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        }];
        let clicks = if double { 2 } else { 1 };
        for _ in 0..clicks {
            records.push(Record::Mouse {
                dx: 0,
                dy: 0,
                data: 0,
                flags: dn,
            });
            records.push(Record::Mouse {
                dx: 0,
                dy: 0,
                data: 0,
                flags: up,
            });
        }
        let sent = send_tagged(&records);
        if sent < records.len() {
            return partial_send_outcome(&records, sent, &mut send_tagged);
        }
        ActOutcome::Applied {
            via: "send_input_click".to_owned(),
            verified: false,
        }
    }

    pub fn scroll_at(
        &mut self,
        obs: &Observation,
        fx: i32,
        fy: i32,
        direction: ScrollDir,
        amount: u32,
    ) -> ActOutcome {
        if amount == 0 || amount > 20 {
            return ActOutcome::Refused {
                code: "invalid_arguments".to_owned(),
                reason: "scroll amount must be 1..=20".to_owned(),
            };
        }
        if let Err(out) = check_user_not_holding(&self.held_vks()) {
            return out;
        }
        if let Err(out) = check_target_foreground(obs.target) {
            return out;
        }
        let (px, py) = obs.frame_to_physical(fx, fy);
        if window_root_at_point(px, py) != obs.target.hwnd {
            return ActOutcome::StaleTarget {
                reason: "scroll point is not over the target window".to_owned(),
            };
        }
        let (screen, _) = virtual_screen_and_layout();
        let dx = match absolute_coord(px, screen.x, screen.w) {
            Ok(v) => v,
            Err(reason) => {
                return ActOutcome::Refused {
                    code: "invalid_coordinates".to_owned(),
                    reason,
                };
            }
        };
        let dy = match absolute_coord(py, screen.y, screen.h) {
            Ok(v) => v,
            Err(reason) => {
                return ActOutcome::Refused {
                    code: "invalid_coordinates".to_owned(),
                    reason,
                };
            }
        };
        let delta = (amount as i32)
            * WHEEL_DELTA
            * match direction {
                ScrollDir::Up => 1,
                ScrollDir::Down => -1,
            };
        let records = vec![
            Record::Mouse {
                dx,
                dy,
                data: 0,
                flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            },
            Record::Mouse {
                dx: 0,
                dy: 0,
                data: delta,
                flags: MOUSEEVENTF_WHEEL,
            },
        ];
        let sent = send_tagged(&records);
        if sent < records.len() {
            return partial_send_outcome(&records, sent, &mut send_tagged);
        }
        ActOutcome::Applied {
            via: "send_input_scroll".to_owned(),
            verified: false,
        }
    }

    /// Type text one character per `SendInput` call with [`TYPE_GAP_MS`] pacing,
    /// watching hooks, user input, modifiers, and foreground root between characters.
    pub fn type_text(&mut self, target: Target, text: &str) -> ActOutcome {
        if hooks::is_stopped_global() {
            return ActOutcome::Refused {
                code: "killed".to_owned(),
                reason: "kill switch active".to_owned(),
            };
        }
        if hooks::is_paused_global() {
            return ActOutcome::Refused {
                code: "user_takeover".to_owned(),
                reason: "Drive paused after user input".to_owned(),
            };
        }
        if let Err(out) = check_user_not_holding(&self.held_vks()) {
            return out;
        }
        if let Err(out) = check_target_foreground(target) {
            return out;
        }

        let input_at_start = hooks::user_input_count();
        let normalized = text.replace("\r\n", "\n");

        for (idx, ch) in normalized.chars().enumerate() {
            if idx > 0 {
                std::thread::sleep(Duration::from_millis(TYPE_GAP_MS));
                if hooks::is_stopped_global() {
                    let released = self.release_all();
                    return ActOutcome::OutcomeUnknown {
                        released_keys: released,
                        reason: format!("kill switch stopped typing after {idx} chars"),
                    };
                }
                if hooks::is_paused_global() || hooks::user_input_count() != input_at_start {
                    let released = self.release_all();
                    return ActOutcome::OutcomeUnknown {
                        released_keys: released,
                        reason: format!("user input paused Drive typing after {idx} chars"),
                    };
                }
                if let Err(out) = check_user_not_holding(&self.held_vks()) {
                    let _ = self.release_all();
                    return out;
                }
                if let Err(out) = check_target_foreground(target) {
                    let _ = self.release_all();
                    return out;
                }
            }

            let recs = char_records(ch);
            let sent = send_tagged(&recs);
            if sent < recs.len() {
                return partial_send_outcome(&recs, sent, &mut send_tagged);
            }
        }

        ActOutcome::Applied {
            via: "send_input_type".to_owned(),
            verified: false,
        }
    }

    /// Press and release a key chord (e.g. `["ctrl", "s"]`), resolving punctuation
    /// with `VkKeyScanExW` against the foreground thread's keyboard layout.
    pub fn key_chord(&mut self, target: Target, keys: &[String]) -> ActOutcome {
        if keys.is_empty() {
            return ActOutcome::Refused {
                code: "invalid_arguments".to_owned(),
                reason: "key chord must not be empty".to_owned(),
            };
        }
        if hooks::is_stopped_global() {
            return ActOutcome::Refused {
                code: "killed".to_owned(),
                reason: "kill switch active".to_owned(),
            };
        }
        if let Err(out) = check_user_not_holding(&self.held_vks()) {
            return out;
        }
        if let Err(out) = check_target_foreground(target) {
            return out;
        }
        let (_, fg_layout) = virtual_screen_and_layout();
        let layout = match self.held_layout {
            Some(raw) => HKL(raw as *mut c_void),
            None => fg_layout,
        };
        let mut resolved = Vec::with_capacity(keys.len());
        for raw_key in keys {
            let vk = match resolve_key_name(raw_key) {
                Ok(Vk::Code(code)) => code,
                Ok(Vk::NeedsLayout(ch)) => match lookup_on_layout(layout, ch) {
                    Ok(code) => code,
                    Err(reason) => {
                        return ActOutcome::Refused {
                            code: "unsupported_key".to_owned(),
                            reason,
                        };
                    }
                },
                Err(reason) => {
                    return ActOutcome::Refused {
                        code: "unsupported_key".to_owned(),
                        reason,
                    };
                }
            };
            resolved.push(vk);
        }

        let mut records = Vec::with_capacity(resolved.len() * 2);
        for &vk in &resolved {
            let ext = if EXTENDED_VKS.contains(&vk) {
                KEYEVENTF_EXTENDEDKEY
            } else {
                0
            };
            records.push(Record::Key {
                vk,
                scan: 0,
                flags: ext,
            });
        }
        for &vk in resolved.iter().rev() {
            let ext = if EXTENDED_VKS.contains(&vk) {
                KEYEVENTF_EXTENDEDKEY
            } else {
                0
            };
            records.push(Record::Key {
                vk,
                scan: 0,
                flags: ext | KEYEVENTF_KEYUP,
            });
        }

        self.held_layout = Some(layout.0 as isize);
        let sent = send_tagged(&records);
        if sent < records.len() {
            self.held.clear();
            self.held_layout = None;
            return partial_send_outcome(&records, sent, &mut send_tagged);
        }
        self.held_layout = None;
        ActOutcome::Applied {
            via: "send_input_key".to_owned(),
            verified: false,
        }
    }
}

/// Public helper for callers checking `foreground_root_hwnd` without importing `windows`.
pub fn is_target_foreground(target: Target) -> bool {
    foreground_root_hwnd() == target.hwnd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_send_releases_only_what_was_pressed_and_returns_outcome_unknown() {
        let recs = vec![
            Record::Key {
                vk: 0xA2,
                scan: 0,
                flags: 0,
            }, // Ctrl down
            Record::Key {
                vk: 0x53,
                scan: 0,
                flags: 0,
            }, // S down
            Record::Key {
                vk: 0x53,
                scan: 0,
                flags: KEYEVENTF_KEYUP,
            },
            Record::Key {
                vk: 0xA2,
                scan: 0,
                flags: KEYEVENTF_KEYUP,
            },
        ];
        let mut released = Vec::new();
        let out = partial_send_outcome(&recs, 2, &mut |r| {
            released.extend_from_slice(r);
            r.len()
        });
        assert!(matches!(out, ActOutcome::OutcomeUnknown { .. }));
        assert_eq!(released.len(), 2);
        assert!(matches!(
            released[0],
            Record::Key {
                vk: 0x53,
                flags,
                ..
            } if flags & KEYEVENTF_KEYUP != 0
        ));
        assert!(matches!(
            released[1],
            Record::Key {
                vk: 0xA2,
                flags,
                ..
            } if flags & KEYEVENTF_KEYUP != 0
        ));
    }

    #[test]
    fn user_held_modifier_or_mouse_button_is_refused() {
        assert!(modifier_and_button_guard(&|vk| vk == 0xA0, &[]).is_err());
        assert!(modifier_and_button_guard(&|vk| vk == 0xA2, &[0xA2]).is_ok());
        assert!(modifier_and_button_guard(&|vk| vk == VK_LBUTTON, &[]).is_err());
    }

    #[test]
    fn layout_vk_rejects_missing_or_shifted_keys() {
        assert_eq!(layout_vk('a', 0x0041).unwrap(), 0x41);
        assert!(layout_vk('~', -1).is_err());
        assert!(layout_vk('!', 0x0131).is_err());
    }

    #[test]
    fn absolute_coord_maps_and_bounds_checks() {
        let mid = absolute_coord(640, 0, 1280).unwrap();
        assert!((32000..=33500).contains(&mid), "mid={mid}");
        assert!(absolute_coord(-1, 0, 1280).is_err());
        assert!(absolute_coord(1280, 0, 1280).is_err());
    }

    #[test]
    fn tagged_win32_inputs_carry_dive_tag() {
        let k = to_win32_input(&Record::Key {
            vk: 0x41,
            scan: 0,
            flags: 0,
        });
        let m = to_win32_input(&Record::Mouse {
            dx: 100,
            dy: 200,
            data: 0,
            flags: MOUSEEVENTF_LEFTDOWN,
        });
        // SAFETY: Reading fields matching the initialized union tags.
        unsafe {
            assert_eq!(k.Anonymous.ki.dwExtraInfo, DIVE_TAG);
            assert_eq!(m.Anonymous.mi.dwExtraInfo, DIVE_TAG);
        }
    }
}
