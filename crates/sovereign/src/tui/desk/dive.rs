//! Dive panel: app-wide bottom-right overlay above every room, porting `diveHud`.
//!
//! Safety rules enforced here:
//! - S8: No answer before countdown ends means no (buttons vanish, nothing sent).
//!   Never offers "always". `esc esc` within 1 s stops the active run immediately.
//! - S9: Works only when the daemon is local (`data.local`).
//! - Never displays `raw_line` or raw typed text (only `Typed {n} characters`).
//! - Never reads the system clock inside `draw()`.

use super::canvas::{Canvas, Ink};
use super::face::{self, Pose};
use super::kit;
use super::msg::{self, CoreFx, Key, Tone};
use super::net::Ctx;
use super::rows;
use super::state::DeskState;
use super::text;
use crate::cli_output::sanitize_terminal_text;
use crate::daemon_client::dive::{DiveCreateRunRequest, DiveStreamEvent};
use crate::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

const DONE_CLOSE_SECS: f64 = 8.0;
const DOUBLE_ESC_WINDOW: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    pub run_id: String,
    pub state: String,
    pub mode: String,
    pub target_app: Option<String>,
    pub done_status: Option<String>,
    pub model_summary: Option<String>,
    pub done_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Confirm {
    pub run_id: String,
    pub approval_id: String,
    pub scope: String,
    pub summary: String,
    pub target_app: String,
    pub reason: String,
    pub countdown_s: f64,
    pub expires_at: String,
    pub deadline: f64,
    pub seen_in_asks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub seq: u64,
    pub human_summary: String,
    pub outcome: String,
    pub typed_len: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct State {
    pub open: bool,
    pub task: Option<RunInfo>,
    pub confirm: Option<Confirm>,
    pub steps: Vec<Step>,
    pub cursor: Option<i64>,
    pub stream_started: bool,
    pub status_loaded: bool,
    pub mode: String,
    pub input: String,
    pub cur: usize,
    pub starting: bool,
    pub esc_at: f64,
    pub last_error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            task: None,
            confirm: None,
            steps: Vec::new(),
            cursor: None,
            stream_started: false,
            status_loaded: false,
            mode: "dry_run".to_owned(),
            input: String::new(),
            cur: 0,
            starting: false,
            esc_at: -9.0,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Close,
    CycleMode,
}

#[derive(Debug, Clone)]
pub enum Fx {
    StartStream { cursor: Option<i64> },
    FetchStatus,
    CreateRun { task: String, mode: String },
    StopRun { run_id: String, reason: String },
}

#[derive(Debug, Clone)]
pub enum Msg {
    Event {
        event: DiveStreamEvent,
        at_unix: i64,
    },
    StatusLoaded {
        default_mode: String,
    },
    RunCreated {
        run_id: String,
        resolved_target_app: Option<String>,
    },
    RunCreateFailed(String),
    StreamEnded,
}

impl State {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn has_countdown(&self) -> bool {
        if self.confirm.is_some() {
            return true;
        }
        self.task
            .as_ref()
            .is_some_and(|t| t.done_status.is_some() || is_active_state(&t.state))
    }

    pub fn active_run_id(&self) -> Option<&str> {
        if let Some(ref c) = self.confirm {
            if !c.run_id.is_empty() {
                return Some(&c.run_id);
            }
        }
        if let Some(ref t) = self.task {
            if t.done_status.is_none() && is_active_state(&t.state) && !t.run_id.is_empty() {
                return Some(&t.run_id);
            }
        }
        None
    }

    fn is_input_mode(&self) -> bool {
        self.open
            && self.task.is_none()
            && self.confirm.is_none()
            && self.steps.is_empty()
            && !self.starting
    }
}

fn is_active_state(st: &str) -> bool {
    !matches!(
        st,
        "idle" | "done" | "done_unverified" | "stopped" | "could_not" | "stuck" | "timeout"
    )
}

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw).trim().to_owned()
}

fn val_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(clean)
        .filter(|s| !s.is_empty())
}

pub fn mode_sentence(mode: &str) -> &'static str {
    match mode {
        "background" => "Works without your mouse",
        "drive" => "Uses your mouse and keyboard",
        _ => "Only shows what it would do",
    }
}

fn next_mode(mode: &str) -> &'static str {
    match mode {
        "dry_run" => "background",
        "background" => "drive",
        _ => "dry_run",
    }
}

fn status_line(status: &str) -> &'static str {
    match status {
        "done" => "Done.",
        "done_unverified" => "Done, but not checked. Please look.",
        "stopped" => "Stopped.",
        "timeout" => "Ran out of time.",
        "could_not" | "stuck" => "Could not finish.",
        _ => "Could not finish.",
    }
}

fn outcome_good(outcome: &str) -> bool {
    matches!(outcome, "applied" | "read" | "said" | "dry_run")
}

fn step_display(step: &Step) -> String {
    match step.typed_len {
        Some(n) => format!("Typed {n} characters"),
        None => step.human_summary.clone(),
    }
}

pub fn open(s: &mut DeskState) -> Vec<msg::Fx> {
    if !s.data.local || !s.data.dive_enabled {
        s.say(
            "Dive works only on the computer it is installed on.",
            Tone::Warn,
        );
        return Vec::new();
    }
    s.dive.open = true;
    s.dive.last_error = None;
    let mut fx = Vec::new();
    if !s.dive.stream_started {
        s.dive.stream_started = true;
        fx.push(msg::Fx::Dive(Fx::StartStream {
            cursor: s.dive.cursor,
        }));
    }
    if !s.dive.status_loaded {
        fx.push(msg::Fx::Dive(Fx::FetchStatus));
    }
    fx
}

fn edit_input(d: &mut State, a: usize, b: usize, insert: &str) {
    let chars: Vec<char> = d.input.chars().collect();
    let total = chars.len();
    let a_c = a.min(total);
    let b_c = b.min(total).max(a_c);
    let start = d
        .input
        .char_indices()
        .nth(a_c)
        .map(|(i, _)| i)
        .unwrap_or(d.input.len());
    let end = d
        .input
        .char_indices()
        .nth(b_c)
        .map(|(i, _)| i)
        .unwrap_or(d.input.len());
    d.input.replace_range(start..end, insert);
    d.cur = a_c + insert.chars().count();
}

fn word_left(d: &State) -> usize {
    let chars: Vec<char> = d.input.chars().collect();
    let mut i = d.cur.min(chars.len());
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !chars[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    if !s.data.local || !s.dive.open {
        return;
    }

    // Auto-close completed runs after 8 s.
    if let Some(done_at) = s.dive.task.as_ref().and_then(|t| t.done_at) {
        if s.now - done_at >= DONE_CLOSE_SECS && s.dive.confirm.is_none() {
            s.dive.open = false;
            s.dive.task = None;
            s.dive.steps.clear();
            return;
        }
    }

    let tones = s.tones;
    let cw = c.w;
    let ch = c.h;
    if cw < 24 || ch < 8 {
        return;
    }

    let full_w = cw < 84;
    let w = if full_w { cw } else { 54.min(cw - 4) };
    let x = if full_w { 0 } else { cw - w - 2 };

    let input_mode = s.dive.is_input_mode();
    let confirm_snap = s.dive.confirm.clone();
    let confirm_left = confirm_snap.as_ref().map(|cf| cf.deadline - s.now);
    let ask_live = confirm_left.is_some_and(|l| l > 0.0);
    let ask_expired = confirm_left.is_some_and(|l| l <= 0.0);
    let task_snap = s.dive.task.clone();
    let step_count = s.dive.steps.len().min(3) as i32;

    let h = if input_mode {
        9
    } else if ask_live || ask_expired {
        13.min(ch - 2)
    } else if task_snap.as_ref().is_some_and(|t| t.done_status.is_some()) {
        (8 + step_count.min(2)).min(ch - 2)
    } else {
        9.min(ch - 2)
    };
    let y = (ch - h - 2).max(1);
    if y < 1 || y + h > ch || x < 0 || x + w > cw {
        return;
    }

    let dive_color = face::name_color(
        &s.data
            .mate("dive")
            .map(|m| m.looks)
            .unwrap_or_else(|| face::looks_for("dive")),
        &tones,
    );
    let border_col = if ask_live {
        tones.warn
    } else {
        super::tone::mix(tones.line, dive_color, 0.45)
    };
    kit::soft_border(c, x, y, w, h, tones.hover, border_col);

    let show_face = w >= 38 && h >= 7;
    let text_x = if show_face {
        let look = if ask_live {
            Some((-0.6, 0.6))
        } else if s.dive.starting || task_snap.as_ref().is_some_and(|t| t.done_status.is_none()) {
            Some(((s.now * 2.0).sin(), (s.now * 1.4).cos()))
        } else {
            None
        };
        let looks = s
            .data
            .mate("dive")
            .map(|m| m.looks)
            .unwrap_or_else(|| face::looks_for("dive"));
        let pose = Pose {
            look,
            still: s.still,
            ..Pose::default()
        };
        s.faces
            .draw(c, x + 3, y + 1, 10, 5, "Dive", looks, s.now, pose);
        x + 16
    } else {
        x + 3
    };
    let right_pad = 3;
    let tx_w = (x + w - right_pad - text_x).max(4) as usize;
    let full_tx_w = (w - 6).max(4) as usize;

    if input_mode {
        let nx = c.put(
            text_x,
            y + 1,
            "Dive",
            dive_color,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        c.put(
            nx + 1,
            y + 1,
            &text::cut("uses this computer", tx_w.saturating_sub(5)),
            tones.text2,
            Ink::default(),
        );
        let box_w = w - 6;
        let iy = y + 3;
        c.fill(x + 3, iy, box_w, 1, tones.raised);
        if s.dive.input.is_empty() {
            c.put(
                x + 4,
                iy,
                " ",
                tones.canvas,
                Ink {
                    bg: Some(dive_color),
                    ..Ink::default()
                },
            );
            c.put(
                x + 6,
                iy,
                &text::cut("What should Dive do?", (box_w - 4).max(1) as usize),
                tones.muted,
                Ink::default(),
            );
        } else {
            let shown = text::cut(&s.dive.input, (box_w - 3).max(1) as usize);
            c.put(x + 4, iy, &shown, tones.text, Ink::default());
            let cur_cols: usize = s
                .dive
                .input
                .chars()
                .take(s.dive.cur)
                .map(|ch| text::len(&ch.to_string()).max(1))
                .sum();
            let cx = (x + 4 + cur_cols as i32).min(x + 3 + box_w - 2);
            let ch_under = s
                .dive
                .input
                .chars()
                .nth(s.dive.cur)
                .map(|ch| ch.to_string())
                .unwrap_or_else(|| " ".to_owned());
            c.put(
                cx,
                iy,
                &ch_under,
                tones.canvas,
                Ink {
                    bg: Some(dive_color),
                    ..Ink::default()
                },
            );
        }
        let mode_text = mode_sentence(&s.dive.mode);
        c.put(
            x + 3,
            y + 5,
            &text::cut(mode_text, full_tx_w),
            tones.muted,
            Ink::default(),
        );
        let hint = "ctrl o mode   enter start   esc close";
        c.put(
            x + 3,
            y + 7,
            &text::cut(hint, full_tx_w),
            tones.muted,
            Ink::default(),
        );
        c.hit(x, y, w, h, msg::Act::Nothing);
        return;
    }

    // Header: Dive + state line
    let header_status = if let Some(ref t) = task_snap {
        if t.done_status.is_some() {
            "finished".to_owned()
        } else if t.state == "thinking" {
            "is thinking".to_owned()
        } else {
            let app = t.target_app.as_deref().unwrap_or("this computer");
            format!("is using {app}")
        }
    } else if let Some(ref cf) = confirm_snap {
        format!("is using {}", cf.target_app)
    } else if s.dive.starting {
        "is starting".to_owned()
    } else {
        "is ready".to_owned()
    };

    let nx = c.put(
        text_x,
        y + 1,
        "Dive",
        dive_color,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    c.put(
        nx + 1,
        y + 1,
        &text::cut(&header_status, tx_w.saturating_sub(5)),
        tones.text2,
        Ink::default(),
    );

    // Newest 3 steps
    let start_idx = s.dive.steps.len().saturating_sub(3);
    for (i, step) in s.dive.steps[start_idx..].iter().enumerate() {
        let sy = y + 2 + i as i32;
        if sy >= y + 6 {
            break;
        }
        let good = outcome_good(&step.outcome);
        let glyph = if good { "✓" } else { "–" };
        let g_col = if good { tones.ok } else { tones.muted };
        c.put(text_x, sy, glyph, g_col, Ink::default());
        let line = step_display(step);
        c.put(
            text_x + 2,
            sy,
            &text::cut(&line, tx_w.saturating_sub(2)),
            tones.muted,
            Ink::default(),
        );
    }

    if let Some(ref cf) = confirm_snap {
        let left = confirm_left.unwrap_or(0.0);
        let title_str = if cf.scope == "run" {
            format!("Let Dive use {}?", cf.target_app)
        } else {
            let trimmed = cf.summary.trim_end_matches('?');
            format!("{trimmed}?")
        };
        let title_y = y + 6;
        let sub_y = y + 7;
        let bar_y = y + 8;
        let btn_y = y + 10;

        let title_drawn = title_y >= 0 && title_y < ch;
        if title_drawn {
            c.put(
                x + 3,
                title_y,
                &text::cut(&title_str, full_tx_w),
                tones.text,
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
        }

        let detail_note = if cf.scope == "run" {
            if !cf.reason.is_empty() && cf.reason != cf.summary {
                format!("{} · {}", cf.summary, cf.reason)
            } else {
                cf.summary.clone()
            }
        } else {
            cf.reason.clone()
        };
        if sub_y >= 0 && sub_y < ch && !detail_note.is_empty() {
            c.put(
                x + 3,
                sub_y,
                &text::cut(&detail_note, full_tx_w),
                tones.muted,
                Ink::default(),
            );
        }

        if left <= 0.0 {
            if bar_y >= 0 && bar_y < ch {
                kit::meter(c, x + 3, bar_y, w - 6, 0.0, tones.bad, tones.raised);
            }
            if btn_y >= 0 && btn_y < ch {
                c.put(
                    x + 3,
                    btn_y,
                    &text::cut("No answer, so the answer is no.", full_tx_w),
                    tones.warn,
                    Ink::default(),
                );
            }
            // Countdown expired: buttons removed and shown_card must NOT be set.
            return;
        }

        let denom = cf.countdown_s.max(1.0);
        let ratio = (left / denom).clamp(0.0, 1.0);
        let bar_col = if left < 5.0 { tones.bad } else { tones.warn };
        if bar_y >= 0 && bar_y < ch {
            kit::meter(c, x + 3, bar_y, w - 6, ratio, bar_col, tones.raised);
        }

        let count_txt = format!("No answer in {}s means no", left.ceil() as i64);
        let allow_label = if cf.scope == "run" {
            "Allow"
        } else {
            "Allow once"
        };
        let btn_drawn = btn_y >= 0 && btn_y < ch;
        if btn_drawn {
            let bx = kit::button(
                c,
                x + 3,
                btn_y,
                allow_label,
                "ctrl y",
                msg::Act::Allow,
                true,
            );
            let bx2 = kit::button(c, bx, btn_y, "Not now", "ctrl n", msg::Act::Deny, false);
            let cw_len = text::len(&count_txt) as i32;
            let cx = x + w - cw_len - 3;
            if cx > bx2 {
                c.put(cx, btn_y, &count_txt, tones.muted, Ink::default());
            } else if y + 9 >= 0 && y + 9 < ch {
                c.put(x + 3, y + 9, &count_txt, tones.muted, Ink::default());
            }
        }

        if title_drawn && btn_drawn {
            s.shown_card = Some(cf.approval_id.clone());
        }
        return;
    }

    if let Some(ref t) = task_snap {
        if let Some(ref st) = t.done_status {
            let line = status_line(st);
            c.put(
                x + 3,
                y + h - 3,
                &text::cut(line, full_tx_w),
                if st == "done" { tones.ok } else { tones.warn },
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
            if let Some(ref ms) = t.model_summary {
                if !ms.is_empty() {
                    c.put(
                        x + 3,
                        y + h - 2,
                        &text::cut(ms, full_tx_w),
                        tones.muted,
                        Ink::default(),
                    );
                }
            }
            return;
        }
    }

    c.put(
        x + 3,
        y + h - 2,
        &text::cut("esc esc stops it at once", full_tx_w),
        tones.muted,
        Ink::default(),
    );
}

pub fn enter(_s: &mut DeskState) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    let mut fx = Vec::new();
    // S9: only start stream when daemon is on this computer and Dive is enabled.
    if s.data.local && s.data.dive_enabled && !s.dive.stream_started {
        s.dive.stream_started = true;
        fx.push(msg::Fx::Dive(Fx::StartStream {
            cursor: s.dive.cursor,
        }));
        if !s.dive.status_loaded {
            fx.push(msg::Fx::Dive(Fx::FetchStatus));
        }
    }

    // Track whether the pending confirm has appeared in data.asks, and clear it if settled elsewhere.
    if let Some(ref mut cf) = s.dive.confirm {
        let present = s.data.ask_by_id(&cf.approval_id).is_some();
        if present {
            cf.seen_in_asks = true;
        } else if cf.seen_in_asks && s.data.loaded {
            s.dive.confirm = None;
        }
    }

    if let Some(done_at) = s.dive.task.as_ref().and_then(|t| t.done_at) {
        if s.now - done_at >= DONE_CLOSE_SECS && s.dive.confirm.is_none() {
            s.dive.open = false;
            s.dive.task = None;
            s.dive.steps.clear();
        }
    }
    fx
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    // Intercept F4 so Dive opens even when shared input.rs is frozen.
    if *k == Key::F(4) {
        return Some(open(s));
    }

    // S8: esc esc within 1 s while a run is active stops it immediately, before every other esc.
    if *k == Key::Esc {
        if let Some(run_id) = s.dive.active_run_id().map(str::to_owned) {
            let dt = s.now - s.dive.esc_at;
            if (0.0..=DOUBLE_ESC_WINDOW).contains(&dt) {
                s.dive.esc_at = -9.0;
                s.say("Dive stopped.", Tone::Warn);
                return Some(vec![msg::Fx::Dive(Fx::StopRun {
                    run_id,
                    reason: "tui_esc".to_owned(),
                })]);
            }
            s.dive.esc_at = s.now;
            // First esc does its normal job.
            return None;
        }
        if s.dive.is_input_mode() {
            s.dive.open = false;
            s.dive.input.clear();
            s.dive.cur = 0;
            return Some(Vec::new());
        }
        if s.dive.open
            && s.dive
                .task
                .as_ref()
                .is_some_and(|t| t.done_status.is_some())
        {
            s.dive.open = false;
            s.dive.task = None;
            s.dive.steps.clear();
            return Some(Vec::new());
        }
        return None;
    }

    if !s.dive.is_input_mode() {
        return None;
    }

    // One-line Dive task input handling.
    let n = s.dive.input.chars().count();
    match *k {
        Key::Ctrl('o') => {
            s.dive.mode = next_mode(&s.dive.mode).to_owned();
            Some(Vec::new())
        }
        Key::Enter => {
            let task = s.dive.input.trim().to_owned();
            if task.is_empty() {
                return Some(Vec::new());
            }
            if !s.data.local || !s.data.dive_enabled {
                s.say(
                    "Dive works only on the computer it is installed on.",
                    Tone::Warn,
                );
                return Some(Vec::new());
            }
            let mode = s.dive.mode.clone();
            s.dive.input.clear();
            s.dive.cur = 0;
            s.dive.starting = true;
            s.dive.steps.clear();
            Some(vec![msg::Fx::Dive(Fx::CreateRun { task, mode })])
        }
        Key::Backspace => {
            if s.dive.cur > 0 {
                let c = s.dive.cur;
                edit_input(&mut s.dive, c - 1, c, "");
            }
            Some(Vec::new())
        }
        Key::Delete => {
            if s.dive.cur < n {
                let c = s.dive.cur;
                edit_input(&mut s.dive, c, c + 1, "");
            }
            Some(Vec::new())
        }
        Key::DeleteWord => {
            let start = word_left(&s.dive);
            let c = s.dive.cur;
            edit_input(&mut s.dive, start, c, "");
            Some(Vec::new())
        }
        Key::Ctrl('u') => {
            let c = s.dive.cur;
            edit_input(&mut s.dive, 0, c, "");
            Some(Vec::new())
        }
        Key::Left => {
            s.dive.cur = s.dive.cur.saturating_sub(1);
            Some(Vec::new())
        }
        Key::Right => {
            s.dive.cur = (s.dive.cur + 1).min(n);
            Some(Vec::new())
        }
        Key::Home | Key::Ctrl('a') => {
            s.dive.cur = 0;
            Some(Vec::new())
        }
        Key::End | Key::Ctrl('e') => {
            s.dive.cur = n;
            Some(Vec::new())
        }
        Key::Char(ch) if ch >= ' ' => {
            let mut buf = [0u8; 4];
            let part = ch.encode_utf8(&mut buf);
            let c = s.dive.cur;
            edit_input(&mut s.dive, c, c, part);
            Some(Vec::new())
        }
        _ => None,
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::Close => {
            s.dive.open = false;
            Vec::new()
        }
        Act::CycleMode => {
            s.dive.mode = next_mode(&s.dive.mode).to_owned();
            Vec::new()
        }
    }
}

pub fn wheel(_s: &mut DeskState, _d: i32) -> Vec<msg::Fx> {
    Vec::new()
}

pub fn submit(_s: &mut DeskState, _text: String) -> Vec<msg::Fx> {
    Vec::new()
}

/// Apply one Dive SSE event using the receipt Unix timestamp `at_unix`.
/// Keeps `draw()` and `apply()` free of system clock reads while counting down
/// strictly from `expires_at`.
pub fn apply_event(s: &mut DeskState, ev: DiveStreamEvent, at_unix: i64) -> Vec<msg::Fx> {
    if let Some(seq) = ev.seq {
        s.dive.cursor = Some(seq);
    }
    let data = &ev.data;
    match ev.event.as_str() {
        "dive_caption" => Vec::new(),
        "dive_confirm" => {
            let run_id = val_str(data, "run_id").unwrap_or_default();
            let approval_id = match val_str(data, "approval_id") {
                Some(id) => id,
                None => return Vec::new(),
            };
            let scope = val_str(data, "scope").unwrap_or_else(|| "action".to_owned());
            let summary = val_str(data, "summary").unwrap_or_default();
            let target_app =
                val_str(data, "target_app").unwrap_or_else(|| "this computer".to_owned());
            let reason = val_str(data, "reason").unwrap_or_default();
            let countdown_s = data
                .get("countdown_s")
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .unwrap_or(15.0);
            let expires_at = val_str(data, "expires_at").unwrap_or_default();
            let left = rows::parse_rfc3339_unix(&expires_at)
                .map(|exp| (exp - at_unix).max(0) as f64)
                .unwrap_or(0.0);
            let seen_in_asks = s.data.ask_by_id(&approval_id).is_some();

            s.dive.open = true;
            s.dive.starting = false;
            if let Some(ref mut t) = s.dive.task {
                if !run_id.is_empty() {
                    t.run_id = run_id.clone();
                }
                if t.target_app.is_none() {
                    t.target_app = Some(target_app.clone());
                }
                t.state = "needs_you".to_owned();
                t.done_status = None;
                t.done_at = None;
            } else {
                s.dive.task = Some(RunInfo {
                    run_id: run_id.clone(),
                    state: "needs_you".to_owned(),
                    mode: s.dive.mode.clone(),
                    target_app: Some(target_app.clone()),
                    done_status: None,
                    model_summary: None,
                    done_at: None,
                });
            }

            s.dive.confirm = Some(Confirm {
                run_id,
                approval_id,
                scope,
                summary,
                target_app,
                reason,
                countdown_s,
                expires_at,
                deadline: s.now + left,
                seen_in_asks,
            });
            // Pull fresh approvals immediately so `input::decide` finds the confirm card.
            vec![msg::Fx::Core(CoreFx::Refresh)]
        }
        "dive_state" => {
            let run_id = val_str(data, "run_id");
            let state = val_str(data, "state").unwrap_or_else(|| "working".to_owned());
            let mode = val_str(data, "mode").unwrap_or_else(|| s.dive.mode.clone());
            let target_app = val_str(data, "target_app");
            if state == "idle" {
                return Vec::new();
            }
            s.dive.open = true;
            s.dive.starting = false;
            if state != "needs_you" {
                s.dive.confirm = None;
            }
            let same_run = match (&s.dive.task, &run_id) {
                (Some(t), Some(rid)) => t.run_id == *rid,
                _ => false,
            };
            if !same_run && run_id.is_some() {
                s.dive.steps.clear();
            }
            s.dive.task = Some(RunInfo {
                run_id: run_id
                    .or_else(|| s.dive.task.as_ref().map(|t| t.run_id.clone()))
                    .unwrap_or_default(),
                state,
                mode,
                target_app: target_app
                    .or_else(|| s.dive.task.as_ref().and_then(|t| t.target_app.clone())),
                done_status: None,
                model_summary: None,
                done_at: None,
            });
            Vec::new()
        }
        "dive_action" => {
            let seq = data.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let human_summary = val_str(data, "human_summary").unwrap_or_default();
            let outcome = val_str(data, "outcome").unwrap_or_default();
            let typed_len = data
                .get("typed_len")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            // Never store or show `raw_line` or typed text.
            // Only clear an active confirm when the action belongs to that exact run.
            let run_id = val_str(data, "run_id");
            let clear_confirm = s.dive.confirm.as_ref().is_some_and(|cf| {
                !cf.run_id.is_empty() && run_id.as_deref() == Some(cf.run_id.as_str())
            });
            if clear_confirm {
                s.dive.confirm = None;
            }
            if !s.dive.steps.iter().any(|st| st.seq == seq && seq != 0) {
                s.dive.steps.push(Step {
                    seq,
                    human_summary,
                    outcome,
                    typed_len,
                });
                if s.dive.steps.len() > 20 {
                    let excess = s.dive.steps.len() - 20;
                    s.dive.steps.drain(0..excess);
                }
            }
            s.dive.open = true;
            Vec::new()
        }
        "dive_done" => {
            let run_id = val_str(data, "run_id").unwrap_or_default();
            let status = val_str(data, "status").unwrap_or_else(|| "could_not".to_owned());
            let model_summary = val_str(data, "model_summary");
            s.dive.confirm = None;
            s.dive.starting = false;
            s.dive.open = true;
            let prev_mode = s
                .dive
                .task
                .as_ref()
                .map(|t| t.mode.clone())
                .unwrap_or_else(|| s.dive.mode.clone());
            let prev_app = s.dive.task.as_ref().and_then(|t| t.target_app.clone());
            s.dive.task = Some(RunInfo {
                run_id,
                state: status.clone(),
                mode: prev_mode,
                target_app: prev_app,
                done_status: Some(status),
                model_summary,
                done_at: Some(s.now),
            });
            Vec::new()
        }
        _ => Vec::new(),
    }
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {
        Msg::Event { event, at_unix } => apply_event(s, event, at_unix),
        Msg::StatusLoaded { default_mode } => {
            s.dive.status_loaded = true;
            if matches!(default_mode.as_str(), "dry_run" | "background" | "drive") {
                s.dive.mode = default_mode;
            }
            Vec::new()
        }
        Msg::RunCreated {
            run_id,
            resolved_target_app,
        } => {
            s.dive.starting = false;
            // The run id comes from `dive_confirm` first; do not overwrite it if already set.
            if let Some(ref mut t) = s.dive.task {
                if t.run_id.is_empty() {
                    t.run_id = run_id;
                }
                if t.target_app.is_none() {
                    t.target_app = resolved_target_app;
                }
            } else {
                s.dive.task = Some(RunInfo {
                    run_id,
                    state: "working".to_owned(),
                    mode: s.dive.mode.clone(),
                    target_app: resolved_target_app,
                    done_status: None,
                    model_summary: None,
                    done_at: None,
                });
            }
            Vec::new()
        }
        Msg::RunCreateFailed(err) => {
            s.dive.starting = false;
            s.dive.last_error = Some(err.clone());
            s.say(err.clone(), Tone::Warn);
            if err.contains("already working") {
                let mut fx = vec![msg::Fx::Dive(Fx::FetchStatus)];
                if !s.dive.stream_started {
                    fx.push(msg::Fx::Dive(Fx::StartStream {
                        cursor: s.dive.cursor,
                    }));
                }
                fx
            } else {
                Vec::new()
            }
        }
        Msg::StreamEnded => {
            s.dive.stream_started = false;
            Vec::new()
        }
    }
}

/// Returns the active confirm's approval id ONLY while its countdown is still above 0.
pub fn ask(s: &DeskState) -> Option<String> {
    if !s.data.local || !s.data.dive_enabled {
        return None;
    }
    let cf = s.dive.confirm.as_ref()?;
    if cf.deadline - s.now > 0.0 {
        Some(cf.approval_id.clone())
    } else {
        None
    }
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub async fn run(fx: Fx, ctx: Ctx) {
    match fx {
        Fx::StartStream { cursor } => {
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<SupervisedUpdate<DiveStreamEvent>>();
            let client = ctx.client.clone();
            let stream_task = tokio::spawn(async move {
                let _ = client
                    .stream_dive_events_supervised(
                        cursor,
                        ReconnectPolicy::default(),
                        cancel_rx,
                        ev_tx,
                    )
                    .await;
            });
            let out_tx = ctx.tx.clone();
            while let Some(update) = ev_rx.recv().await {
                match update {
                    SupervisedUpdate::Event(event) => {
                        let at_unix = rows::now_unix_secs();
                        if out_tx
                            .send(msg::Msg::Dive(Msg::Event { event, at_unix }))
                            .is_err()
                        {
                            break;
                        }
                    }
                    SupervisedUpdate::Closed => {
                        let _ = out_tx.send(msg::Msg::Dive(Msg::StreamEnded));
                        break;
                    }
                    _ => {}
                }
            }
            let _ = cancel_tx.send(true);
            let _ = stream_task.await;
        }
        Fx::FetchStatus => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            if let Ok(st) = ctx.client.dive_status().await {
                let _ = ctx.tx.send(msg::Msg::Dive(Msg::StatusLoaded {
                    default_mode: clean(&st.default_mode),
                }));
            }
        }
        Fx::CreateRun { task, mode } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let req = DiveCreateRunRequest {
                task,
                mode,
                target_app: None,
                target_hwnd: None,
                source: "tui".to_owned(),
                tts_muted: Some(true),
            };
            match ctx.client.create_dive_run(&req).await {
                Ok(resp) => {
                    let _ = ctx.tx.send(msg::Msg::Dive(Msg::RunCreated {
                        run_id: clean(&resp.run_id),
                        resolved_target_app: resp
                            .resolved_target_app
                            .as_deref()
                            .map(clean)
                            .filter(|s| !s.is_empty()),
                    }));
                }
                Err(err) => {
                    let msg_text = if err.code == "run_active" {
                        "Dive is already working. Checking its status — once shown, press esc esc to stop."
                            .to_owned()
                    } else {
                        format!("Could not start Dive: {}", clean(&err.message))
                    };
                    let _ = ctx.tx.send(msg::Msg::Dive(Msg::RunCreateFailed(msg_text)));
                }
            }
        }
        Fx::StopRun { run_id, reason } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            if let Err(err) = ctx.client.stop_dive_run(&run_id, Some(&reason)).await {
                let _ = ctx.tx.send(msg::Msg::Toast(
                    Tone::Warn,
                    format!("Could not stop Dive: {}", clean(&err.message)),
                ));
            }
        }
    }
}
