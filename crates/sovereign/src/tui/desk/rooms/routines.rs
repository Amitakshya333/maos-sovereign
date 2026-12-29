//! Routines room (Order 07): Week grid in local time, List view with run history,
//! pause/resume (optimistic with rollback), run now, double-press delete, and `n` creation.

use super::super::canvas::{Canvas, Ink};
use super::super::chrome;
use super::super::face::Pose;
use super::super::kit;
use super::super::msg::{self, Key, Room, Tone};
use super::super::net::Ctx;
use super::super::rows::{
    ago_with_offset, clock_with_offset, local_offset_secs, now_unix_secs, Ask, RoutineRow,
};
use super::super::state::DeskState;
use super::super::text;
use super::super::tone::mix;
use super::pane;
use crate::cli_output::sanitize_terminal_text;
use crate::daemon_client::ring::PatchRoutineRequest;
use serde_json::Value;

const DOUBLE_PRESS_SECS: f64 = 3.0;
/// Columns of the wide List view: what runs, when, and its state.
const COL_WHEN: i32 = 52;
const COL_STATE: i32 = 84;
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const DAY_PLURALS: [&str; 7] = [
    "Mondays",
    "Tuesdays",
    "Wednesdays",
    "Thursdays",
    "Fridays",
    "Saturdays",
    "Sundays",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineTone {
    Accent,
    Warn,
    Bad,
    Info,
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineRunRow {
    pub status: String,
    pub at: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub loaded: bool,
    pub routines: Vec<RoutineRow>,
    pub selected: usize,
    pub runs: Vec<RoutineRunRow>,
    pub delete_armed: Option<(String, f64)>,
    pub error: Option<String>,
    pub now_unix: i64,
    pub offset_secs: i32,
}

impl State {
    pub fn refresh_clock(&mut self) {
        let now = now_unix_secs();
        self.now_unix = now;
        self.offset_secs = local_offset_secs(now);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Select(usize),
}

#[derive(Debug, Clone)]
pub enum Fx {
    LoadRoutines,
    LoadRuns(String),
    PatchEnabled {
        id: String,
        enabled: bool,
        prev_enabled: bool,
    },
    RunNow {
        id: String,
        who_name: String,
    },
    Delete(String),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Loaded(Result<Vec<RoutineRow>, String>),
    Runs(Result<Vec<RoutineRunRow>, String>),
    Patched {
        id: String,
        prev_enabled: bool,
        result: Result<(), String>,
    },
    Ran {
        who_name: String,
        result: Result<(), String>,
    },
    Deleted {
        id: String,
        result: Result<(), String>,
    },
}

fn parse_hhmm(s: &str) -> Option<(i32, i32)> {
    let (h_s, m_s) = s.trim().split_once(':')?;
    let h: i32 = h_s.parse().ok()?;
    let m: i32 = m_s.parse().ok()?;
    if (0..=23).contains(&h) && (0..=59).contains(&m) {
        Some((h, m))
    } else {
        None
    }
}

fn shift_hhmm(h: i32, m: i32, offset_secs: i32) -> (i32, i32, i32) {
    let total_mins = h * 60 + m + offset_secs / 60;
    let day_shift = total_mins.div_euclid(1440);
    let mins_in_day = total_mins.rem_euclid(1440);
    (mins_in_day / 60, mins_in_day % 60, day_shift)
}

fn weekday_index(word: &str) -> Option<usize> {
    match word.to_ascii_lowercase().as_str() {
        "monday" | "mondays" | "mon" => Some(0),
        "tuesday" | "tuesdays" | "tue" => Some(1),
        "wednesday" | "wednesdays" | "wed" => Some(2),
        "thursday" | "thursdays" | "thu" => Some(3),
        "friday" | "fridays" | "fri" => Some(4),
        "saturday" | "saturdays" | "sat" => Some(5),
        "sunday" | "sundays" | "sun" => Some(6),
        _ => None,
    }
}

/// Convert a daemon UTC schedule string to a local-time plain sentence using explicit `offset_secs`.
pub fn schedule_sentence(schedule: &str, offset_secs: i32) -> String {
    let trimmed = sanitize_terminal_text(schedule.trim());
    let lower = trimmed.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("every ") {
        let rest = rest.trim();
        if let Some((num_s, unit)) = split_num_unit(rest) {
            return match unit {
                "s" => {
                    if num_s == 1 {
                        "Every second".to_owned()
                    } else {
                        format!("Every {num_s} seconds")
                    }
                }
                "m" => {
                    if num_s == 1 {
                        "Every minute".to_owned()
                    } else {
                        format!("Every {num_s} minutes")
                    }
                }
                "h" => {
                    if num_s == 1 {
                        "Every hour".to_owned()
                    } else {
                        format!("Every {num_s} hours")
                    }
                }
                _ => trimmed,
            };
        }
        return trimmed;
    }

    if let Some(time_s) = lower.strip_prefix("daily ") {
        if let Some((h, m)) = parse_hhmm(time_s) {
            let (lh, lm, _) = shift_hhmm(h, m, offset_secs);
            return format!("Every day at {lh:02}:{lm:02}");
        }
        return trimmed;
    }

    if let Some(time_s) = lower.strip_prefix("weekdays ") {
        if let Some((h, m)) = parse_hhmm(time_s) {
            let (lh, lm, day_shift) = shift_hhmm(h, m, offset_secs);
            if day_shift != 0 {
                return format!("Weekdays at {h:02}:{m:02} UTC");
            }
            return format!("Weekdays at {lh:02}:{lm:02}");
        }
        return trimmed;
    }

    if let Some(rest) = trimmed.strip_prefix("at ") {
        let clock = clock_with_offset(rest.trim(), offset_secs);
        if !clock.is_empty() {
            let date_part = format_once_date(rest.trim(), offset_secs);
            return if date_part.is_empty() {
                format!("Once at {clock}")
            } else {
                format!("Once, {date_part} at {clock}")
            };
        }
        return trimmed;
    }

    if let Some((day_word, time_s)) = lower.split_once(' ') {
        if let (Some(day_idx), Some((h, m))) = (weekday_index(day_word), parse_hhmm(time_s)) {
            let (lh, lm, day_shift) = shift_hhmm(h, m, offset_secs);
            let local_day = (day_idx as i32 + day_shift).rem_euclid(7) as usize;
            return format!("{} at {lh:02}:{lm:02}", DAY_PLURALS[local_day]);
        }
    }

    trimmed
}

fn split_num_unit(s: &str) -> Option<(u64, &str)> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let n: u64 = s[..digits].parse().ok()?;
    let unit = s[digits..].trim();
    Some((n, unit))
}

fn is_short_interval(schedule: &str) -> bool {
    let lower = schedule.trim().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("every ") else {
        return false;
    };
    let Some((n, unit)) = split_num_unit(rest.trim()) else {
        return false;
    };
    let secs = match unit {
        "s" => n,
        "m" => n.saturating_mul(60),
        "h" => n.saturating_mul(3600),
        _ => return false,
    };
    secs < 6 * 3600
}

fn format_once_date(rfc3339: &str, offset_secs: i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(ts) = super::super::rows::parse_rfc3339_unix(rfc3339) else {
        return String::new();
    };
    let local = ts.saturating_add(i64::from(offset_secs));
    let dt = chrono::DateTime::from_timestamp(local, 0);
    let Some(dt) = dt else {
        return String::new();
    };
    use chrono::Datelike as _;
    let m = dt.month().saturating_sub(1) as usize;
    let d = dt.day();
    format!("{d} {}", MONTHS.get(m).copied().unwrap_or(""))
}

/// First matching row wins per `07-library-routines-system.md` §2.
pub fn routine_state(r: &RoutineRow, asks: &[Ask], offset_secs: i32) -> (String, RoutineTone) {
    if r.running_since.as_deref().is_some_and(|s| !s.is_empty()) {
        return ("working".to_owned(), RoutineTone::Accent);
    }
    if let Some(ref tid) = r.thread_id {
        if asks
            .iter()
            .any(|a| a.thread_id.as_deref() == Some(tid.as_str()))
        {
            return ("needs you".to_owned(), RoutineTone::Warn);
        }
    }
    if !r.enabled && r.last_status.as_deref() == Some("failed") {
        return (
            format!("stopped after {} failures", r.fail_count),
            RoutineTone::Bad,
        );
    }
    if r.last_status.as_deref() == Some("failed") {
        let label = if r.fail_count > 1 {
            format!("failed {} times", r.fail_count)
        } else {
            "failed".to_owned()
        };
        return (label, RoutineTone::Bad);
    }
    if !r.enabled {
        return ("paused".to_owned(), RoutineTone::Info);
    }
    let next_s = r
        .next_run_at
        .as_deref()
        .map(|at| clock_with_offset(at, offset_secs))
        .filter(|s| !s.is_empty())
        .map(|c| format!("next {c}"))
        .unwrap_or_else(|| "next".to_owned());
    (next_s, RoutineTone::Muted)
}

fn sort_routines(list: &mut [RoutineRow]) {
    list.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| match (&a.next_run_at, &b.next_run_at) {
                (Some(na), Some(nb)) => na.cmp(nb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.title_sentence.cmp(&b.title_sentence),
            })
    });
}

/// Returns `(day_idx 0=Mon..6=Sun, hour_f64)` slots in local time for the Week grid.
fn week_slots(schedule: &str, offset_secs: i32) -> Vec<(usize, f64)> {
    let lower = schedule.trim().to_ascii_lowercase();
    if let Some(time_s) = lower.strip_prefix("daily ") {
        if let Some((h, m)) = parse_hhmm(time_s) {
            let (lh, lm, _) = shift_hhmm(h, m, offset_secs);
            let hf = lh as f64 + lm as f64 / 60.0;
            return (0..7).map(|d| (d, hf)).collect();
        }
    }
    if let Some(time_s) = lower.strip_prefix("weekdays ") {
        if let Some((h, m)) = parse_hhmm(time_s) {
            let (lh, lm, ds) = shift_hhmm(h, m, offset_secs);
            let hf = lh as f64 + lm as f64 / 60.0;
            return (0..5)
                .map(|d| (((d + ds).rem_euclid(7)) as usize, hf))
                .collect();
        }
    }
    if let Some((day_word, time_s)) = lower.split_once(' ') {
        if let (Some(day_idx), Some((h, m))) = (weekday_index(day_word), parse_hhmm(time_s)) {
            let (lh, lm, ds) = shift_hhmm(h, m, offset_secs);
            let d = ((day_idx as i32 + ds).rem_euclid(7)) as usize;
            return vec![(d, lh as f64 + lm as f64 / 60.0)];
        }
    }
    Vec::new()
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    s.routines.refresh_clock();
    if !s.routines.loaded {
        vec![msg::Fx::Routines(Fx::LoadRoutines)]
    } else if let Some(r) = s.routines.routines.get(s.routines.selected) {
        vec![msg::Fx::Routines(Fx::LoadRuns(r.id.clone()))]
    } else {
        Vec::new()
    }
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    s.routines.refresh_clock();
    Vec::new()
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    match k {
        Key::Up => {
            s.routines.delete_armed = None;
            s.routines.selected = s.routines.selected.saturating_sub(1);
            Some(load_selected_runs(s))
        }
        Key::Down => {
            s.routines.delete_armed = None;
            let max = s.routines.routines.len().saturating_sub(1);
            s.routines.selected = (s.routines.selected + 1).min(max);
            Some(load_selected_runs(s))
        }
        Key::Char(' ') => {
            if let Some(r) = s.routines.routines.get_mut(s.routines.selected) {
                let prev = r.enabled;
                let next = !prev;
                r.enabled = next;
                let id = r.id.clone();
                return Some(vec![msg::Fx::Routines(Fx::PatchEnabled {
                    id,
                    enabled: next,
                    prev_enabled: prev,
                })]);
            }
            Some(Vec::new())
        }
        Key::Ctrl('r') => {
            if let Some(r) = s.routines.routines.get(s.routines.selected) {
                let name = s.data.mate_name(&r.bot_id);
                let id = r.id.clone();
                return Some(vec![msg::Fx::Routines(Fx::RunNow { id, who_name: name })]);
            }
            None
        }
        Key::Char('d') => {
            let Some(r) = s.routines.routines.get(s.routines.selected) else {
                return Some(Vec::new());
            };
            let id = r.id.clone();
            if let Some((ref armed_id, at)) = s.routines.delete_armed {
                if armed_id == &id && s.now - at <= DOUBLE_PRESS_SECS {
                    s.routines.delete_armed = None;
                    return Some(vec![msg::Fx::Routines(Fx::Delete(id))]);
                }
            }
            s.routines.delete_armed = Some((id, s.now));
            s.say("Press d again to delete this routine.", Tone::Warn);
            Some(Vec::new())
        }
        Key::Char('n') => {
            let who = s
                .routines
                .routines
                .get(s.routines.selected)
                .map(|r| r.bot_id.clone())
                .unwrap_or_else(|| "lead".to_owned());
            let fx = s.talk(&who);
            s.set_text("Every Monday at 9:00, ".to_owned());
            Some(fx)
        }
        Key::Enter => {
            if let Some(r) = s.routines.routines.get(s.routines.selected) {
                let who = r.bot_id.clone();
                if r.thread_id.is_some() {
                    return Some(s.talk(&who));
                }
            }
            Some(Vec::new())
        }
        _ => None,
    }
}

fn load_selected_runs(s: &DeskState) -> Vec<msg::Fx> {
    if let Some(r) = s.routines.routines.get(s.routines.selected) {
        vec![msg::Fx::Routines(Fx::LoadRuns(r.id.clone()))]
    } else {
        Vec::new()
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::Select(idx) => {
            s.routines.delete_armed = None;
            if idx < s.routines.routines.len() {
                s.routines.selected = idx;
                return load_selected_runs(s);
            }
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

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    s.routines.refresh_clock();
    match m {
        Msg::Loaded(Ok(mut list)) => {
            s.routines.loaded = true;
            s.routines.error = None;
            sort_routines(&mut list);
            s.routines.routines = list;
            if s.routines.selected >= s.routines.routines.len() {
                s.routines.selected = 0;
            }
            load_selected_runs(s)
        }
        Msg::Loaded(Err(err)) => {
            s.routines.loaded = true;
            s.routines.error = Some(sanitize_terminal_text(&err));
            Vec::new()
        }
        Msg::Runs(Ok(runs)) => {
            s.routines.runs = runs;
            Vec::new()
        }
        Msg::Runs(Err(_)) => Vec::new(),
        Msg::Patched {
            id,
            prev_enabled,
            result,
        } => match result {
            Ok(()) => {
                let is_enabled = s
                    .routines
                    .routines
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.enabled)
                    .unwrap_or(!prev_enabled);
                s.say(
                    if is_enabled {
                        "Back on schedule."
                    } else {
                        "Paused."
                    },
                    Tone::Ok,
                );
                Vec::new()
            }
            Err(err) => {
                if let Some(r) = s.routines.routines.iter_mut().find(|r| r.id == id) {
                    r.enabled = prev_enabled;
                }
                s.say(sanitize_terminal_text(&err), Tone::Warn);
                Vec::new()
            }
        },
        Msg::Ran { who_name, result } => match result {
            Ok(()) => {
                s.say(format!("{who_name} is on it."), Tone::Ok);
                Vec::new()
            }
            Err(err) => {
                s.say(sanitize_terminal_text(&err), Tone::Warn);
                Vec::new()
            }
        },
        Msg::Deleted { id, result } => match result {
            Ok(()) => {
                s.routines.routines.retain(|r| r.id != id);
                if s.routines.selected >= s.routines.routines.len() {
                    s.routines.selected = s.routines.routines.len().saturating_sub(1);
                }
                s.say("Deleted.", Tone::Ok);
                Vec::new()
            }
            Err(err) => {
                s.say(sanitize_terminal_text(&err), Tone::Warn);
                Vec::new()
            }
        },
    }
}

pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub fn can_type(_s: &DeskState) -> bool {
    false
}

pub fn place(s: &DeskState) -> String {
    let tab = Room::Routines
        .tabs()
        .get(s.tab[Room::Routines.idx()])
        .copied()
        .unwrap_or("Week");
    format!("routines {tab}")
}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let now_unix = s.routines.now_unix;
    let offset = s.routines.offset_secs;
    let tab = s.tab[Room::Routines.idx()];
    let list_mode = tab == 1 || w < 90;
    let is_empty = s.routines.routines.is_empty();
    let lw = if list_mode || is_empty { w } else { 42 };
    let list_bg = if lw == w { tones.canvas } else { tones.side };
    c.fill(0, 1, lw, h - 2, list_bg);
    pane::frame(c, lw);

    let tab_items: Vec<(&str, msg::Act)> = Room::Routines
        .tabs()
        .iter()
        .enumerate()
        .map(|(i, n)| (*n, msg::Act::Tab(Room::Routines, i)))
        .collect();
    kit::tabs(c, 3, 2, &tab_items, tab, tones.accent);

    if is_empty {
        let (head, body) = match s.routines.error.as_deref() {
            Some(err) => ("Routines did not load", err),
            None => (
                "Nothing runs on a schedule yet",
                "Describe the task and the time, and a coworker does it.",
            ),
        };
        let pw = (w - 8).min(68);
        // One row taller when the sentence wraps.
        let ph = if pw < 60 { 9 } else { 8 };
        let px = (w - pw) / 2;
        let py = pane::HEAD + 1 + ((h - 5 - ph) * 2 / 5).max(0);
        kit::soft(c, px, py, pw, ph, tones.surface);
        pane::empty(
            c,
            px + 2,
            py + 2,
            pw - 4,
            ph - 4,
            head,
            body,
            &[("n", "new routine")],
        );
        chrome::hints(c, &[("n", "new"), ("ctrl k", "anything")]);
        return;
    }

    // Wide List view is a table; narrower lists stack the same three facts.
    let table = list_mode && w >= 112;
    let row_w = if table { w - 4 } else { (lw - 2).min(100) };
    if table {
        for (x, label) in [(11, "Routine"), (COL_WHEN, "When"), (COL_STATE, "Status")] {
            c.put(x, 5, label, tones.muted, Ink::default());
        }
        pane::rule(c, 3, 6, row_w - 3);
    }

    let short_count = s
        .routines
        .routines
        .iter()
        .filter(|r| is_short_interval(&r.schedule))
        .count();
    let list_top = if table { 8 } else { 6 };
    let has_recent_runs = list_mode && !s.routines.runs.is_empty() && h >= 16;
    let runs_h = if has_recent_runs {
        (s.routines.runs.len().min(5) as i32 + 2).min((h - list_top - 6).max(3))
    } else {
        0
    };
    let short_h = if short_count > 0 { 2 } else { 0 };
    let list_bot = (h - 2 - runs_h - short_h).max(list_top + 4);
    let view_h = (list_bot - list_top).max(1);
    let total_h = s.routines.routines.len() as i32 * 4;
    let sel_y = s.routines.selected as i32 * 4;
    let scroll = if sel_y + 4 > view_h {
        (sel_y + 4 - view_h).max(0)
    } else {
        0
    };
    for i in 0..s.routines.routines.len() {
        let r = s.routines.routines[i].clone();
        let ry = list_top + i as i32 * 4 - scroll;
        if ry < list_top || ry + 2 >= list_bot {
            continue;
        }
        let on = i == s.routines.selected;
        let looks = s
            .data
            .mate(&r.bot_id)
            .map(|m| m.looks)
            .unwrap_or_else(|| super::super::face::looks_for(&r.bot_id));
        if on {
            kit::row_bg(c, 1, ry, row_w, 3, tones.raised);
            let bar = if c.look.ascii { "|" } else { "▌" };
            let bar_col = super::super::face::name_color(&looks, &tones);
            let bar_bg = if pane::plain(c) {
                None
            } else {
                Some(tones.raised)
            };
            for dy in 0..3 {
                c.put(
                    1,
                    ry + dy,
                    bar,
                    bar_col,
                    Ink {
                        bg: bar_bg,
                        ..Ink::default()
                    },
                );
            }
        }
        let name = s.data.mate_name(&r.bot_id);
        s.faces
            .draw(c, 3, ry, 6, 3, &name, looks, s.now, Pose::default());
        let bg = if on { tones.raised } else { list_bg };
        let stack_w = (row_w - 13).max(1) as usize;
        let ((when_x, when_y, when_w), (state_x, state_y, state_w), title_w) = if table {
            c.put(
                11,
                ry + 1,
                &text::cut(&name, (COL_WHEN - 13) as usize),
                tones.muted,
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            (
                (COL_WHEN, ry, (COL_STATE - COL_WHEN - 2) as usize),
                (COL_STATE, ry, (row_w - COL_STATE).max(1) as usize),
                (COL_WHEN - 13) as usize,
            )
        } else {
            ((11, ry + 1, stack_w), (11, ry + 2, stack_w), stack_w)
        };
        c.put(
            11,
            ry,
            &text::cut(&r.title_sentence, title_w),
            if on { tones.text } else { tones.text2 },
            Ink {
                bold: on,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let sched = schedule_sentence(&r.schedule, offset);
        c.put(
            when_x,
            when_y,
            &text::cut(&sched, when_w),
            tones.muted,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let (st_label, st_tone) = routine_state(&r, &s.data.asks, offset);
        let st_col = match st_tone {
            RoutineTone::Accent => tones.accent_text,
            RoutineTone::Warn => tones.warn,
            RoutineTone::Bad => tones.bad,
            RoutineTone::Info => tones.info,
            RoutineTone::Muted => tones.muted,
        };
        c.put(
            state_x,
            state_y,
            &text::cut(&st_label, state_w),
            st_col,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.hit(0, ry - 1, lw, 4, msg::Act::Routines(Act::Select(i)));
    }
    if total_h > view_h {
        kit::scrollbar(c, (lw - 1).max(0), list_top, view_h, total_h, scroll, |_| {
            msg::Act::Nothing
        });
    }

    let mut foot_y = list_bot;
    if short_count > 0 && foot_y < h - 2 {
        c.put(
            3,
            foot_y,
            &format!("Runs all day: {short_count}"),
            tones.muted,
            Ink {
                bg: Some(list_bg),
                ..Ink::default()
            },
        );
        foot_y += 2;
    }

    if has_recent_runs {
        let mut ry = (h - 2 - runs_h).max(foot_y);
        if ry < h - 2 {
            pane::section(c, 3, ry, row_w - 3, "Recent runs", None);
            ry += 1;
            for run in s.routines.runs.iter().take(5) {
                if ry >= h - 2 {
                    break;
                }
                let (mark, col) = match run.status.as_str() {
                    "completed" | "done" | "ok" => ("✓", tones.ok),
                    "failed" | "error" => ("×", tones.bad),
                    _ => ("•", tones.muted),
                };
                let age = ago_with_offset(&run.at, now_unix, offset);
                c.put(
                    3,
                    ry,
                    mark,
                    col,
                    Ink {
                        bg: Some(list_bg),
                        ..Ink::default()
                    },
                );
                let line = format!("{age}  {}", run.summary);
                c.put(
                    5,
                    ry,
                    &text::cut(&line, (lw - 8).max(1) as usize),
                    tones.text2,
                    Ink {
                        bg: Some(list_bg),
                        ..Ink::default()
                    },
                );
                ry += 1;
            }
        }
    }

    if !list_mode {
        draw_week_grid(c, s, lw, w, h, now_unix, offset);
    }

    chrome::hints(
        c,
        &[
            ("↑↓", "move"),
            ("← →", "week, list"),
            ("ctrl r", "run now"),
            ("space", "pause"),
            ("n", "new"),
            ("ctrl k", "anything"),
        ],
    );
}

fn draw_week_grid(
    c: &mut Canvas<msg::Act>,
    s: &DeskState,
    lw: i32,
    w: i32,
    h: i32,
    now_unix: i64,
    offset: i32,
) {
    let tones = c.tones;
    let x0 = lw + 9;
    let dw = ((w - x0 - 2) / 7).max(4);
    let top = 5i32;
    let h0 = 7.0f64;
    let rows = (h - 8).max(4) as f64;
    let per = rows / 12.0;
    let y_of = |hr: f64| -> i32 { top + (((hr - h0) * per) + 0.5).floor() as i32 };
    let vsep = if c.look.ascii { "|" } else { "│" };

    // 1970-01-01 was a Thursday, and `DAYS` starts on Monday.
    let today = (now_unix + i64::from(offset)).div_euclid(86_400) + 3;
    let grid_w = (dw * 7).max(0);
    let hrule = if c.look.ascii { "-" } else { "─" };
    for hr in [8, 10, 12, 14, 16, 18] {
        let y = y_of(hr as f64);
        if y < h - 2 {
            c.put(
                x0,
                y,
                &hrule.repeat(grid_w as usize),
                tones.line,
                Ink::default(),
            );
            c.put(
                lw + 2,
                y,
                &format!("{hr:02}:00"),
                tones.muted,
                Ink::default(),
            );
        }
    }
    for (i, d) in DAYS.iter().enumerate() {
        let x = x0 + i as i32 * dw;
        let on = today.rem_euclid(7) == i as i64;
        for dy in pane::HEAD..(h - 1) {
            c.put(x - 1, dy, vsep, tones.line, Ink::default());
        }
        c.put(
            x,
            pane::HEAD - 1,
            d,
            if on { tones.accent_text } else { tones.muted },
            Ink {
                bold: on,
                ..Ink::default()
            },
        );
    }
    // Live current-time indicator line across today's column.
    let local_secs = (now_unix + i64::from(offset)).rem_euclid(86_400);
    let now_hr = local_secs as f64 / 3600.0;
    if (h0..=19.0).contains(&now_hr) {
        let ny = y_of(now_hr);
        let today_col = today.rem_euclid(7) as i32;
        if ny >= top && ny < h - 2 && (0..7).contains(&today_col) {
            let tx = x0 + today_col * dw;
            let line_ch = if c.look.ascii { "=" } else { "━" };
            c.put(
                tx,
                ny,
                &line_ch.repeat((dw - 1).max(1) as usize),
                tones.accent,
                Ink::default(),
            );
        }
    }

    let sel_who = s
        .routines
        .routines
        .get(s.routines.selected)
        .map(|r| r.bot_id.as_str());
    let mut cell_counts: std::collections::HashMap<(usize, i32), usize> =
        std::collections::HashMap::new();

    for (ri, r) in s.routines.routines.iter().enumerate() {
        if is_short_interval(&r.schedule) {
            continue;
        }
        let col_k = s
            .data
            .mate(&r.bot_id)
            .map(|m| m.looks.base)
            .unwrap_or(tones.accent);
        let hot = sel_who == Some(r.bot_id.as_str());
        for (d, hr) in week_slots(&r.schedule, offset) {
            if hr < 7.0 {
                c.put(
                    x0 + d as i32 * dw,
                    4,
                    &text::cut(
                        &format!("{:02}:00 {}", hr as i32, r.title_sentence),
                        (dw - 1) as usize,
                    ),
                    tones.muted,
                    Ink::default(),
                );
                continue;
            }
            if hr > 19.0 {
                c.put(
                    x0 + d as i32 * dw,
                    h - 3,
                    &text::cut(
                        &format!("{:02}:00 {}", hr as i32, r.title_sentence),
                        (dw - 1) as usize,
                    ),
                    tones.muted,
                    Ink::default(),
                );
                continue;
            }
            let base_y = y_of(hr);
            let slot_n = cell_counts.entry((d, base_y)).or_insert(0);
            let idx_in_slot = *slot_n;
            *slot_n += 1;
            let max_bh = per.floor().max(1.0) as i32;
            let (bx, by, bw, bh) = if max_bh >= 2 && idx_in_slot < max_bh as usize {
                // Stack same-slot routines vertically when rows permit so labels stay readable.
                (
                    x0 + d as i32 * dw,
                    base_y + idx_in_slot as i32,
                    (dw - 1).max(2),
                    1,
                )
            } else if idx_in_slot >= 2 || (idx_in_slot == 1 && dw < 14) {
                let drawn = if max_bh >= 2 {
                    max_bh as usize
                } else if dw >= 14 {
                    2
                } else {
                    1
                };
                let plus = format!("+{}", (*slot_n).saturating_sub(drawn));
                let px = x0 + d as i32 * dw + (dw - 1 - text::len(&plus) as i32).max(0);
                c.put(px, base_y, &plus, tones.muted, Ink::default());
                continue;
            } else if idx_in_slot == 1 {
                let half_w = ((dw - 2) / 2).max(2);
                (x0 + d as i32 * dw + half_w + 1, base_y, half_w, max_bh)
            } else {
                (x0 + d as i32 * dw, base_y, (dw - 1).max(2), max_bh)
            };
            if by >= h - 2 {
                continue;
            }
            let bg = mix(tones.canvas, col_k, if hot { 0.34 } else { 0.16 });
            c.fill(bx, by, bw, bh, bg);
            for j in 0..bh {
                c.put(
                    bx,
                    by + j,
                    "▌",
                    col_k,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
            }
            c.put(
                bx + 2,
                by,
                &text::cut(&r.title_sentence, (bw - 2).max(1) as usize),
                if hot { tones.text } else { tones.text2 },
                Ink {
                    bold: hot,
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            c.hit(bx, by, bw, bh, msg::Act::Routines(Act::Select(ri)));
        }
    }
}

pub fn parse_routine_run_row(v: &Value) -> RoutineRunRow {
    let at = v
        .get("triggered_at")
        .or_else(|| v.get("finished_at"))
        .or_else(|| v.get("started_at"))
        .or_else(|| v.get("created_at"))
        .and_then(Value::as_str)
        .map(sanitize_terminal_text)
        .unwrap_or_default();
    let summary = v
        .get("summary")
        .and_then(Value::as_str)
        .map(sanitize_terminal_text)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            v.get("error")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();
    RoutineRunRow {
        status: v
            .get("status")
            .and_then(Value::as_str)
            .map(sanitize_terminal_text)
            .unwrap_or_default(),
        at,
        summary,
    }
}

pub async fn run(fx: Fx, ctx: Ctx) {
    let _permit = ctx.gate.clone().acquire_owned().await.ok();
    match fx {
        Fx::LoadRoutines => match ctx.client.list_routines(None).await {
            Ok(arr) => {
                let list: Vec<RoutineRow> = arr.iter().filter_map(RoutineRow::from_json).collect();
                let _ = ctx.tx.send(msg::Msg::Routines(Msg::Loaded(Ok(list))));
            }
            Err(e) => {
                let _ = ctx.tx.send(msg::Msg::Routines(Msg::Loaded(Err(e.message))));
            }
        },
        Fx::LoadRuns(id) => match ctx.client.list_routine_runs(&id, 5).await {
            Ok(arr) => {
                let runs = arr.iter().map(parse_routine_run_row).collect();
                let _ = ctx.tx.send(msg::Msg::Routines(Msg::Runs(Ok(runs))));
            }
            Err(e) => {
                let _ = ctx.tx.send(msg::Msg::Routines(Msg::Runs(Err(e.message))));
            }
        },
        Fx::PatchEnabled {
            id,
            enabled,
            prev_enabled,
        } => {
            let req = PatchRoutineRequest {
                enabled: Some(enabled),
                ..PatchRoutineRequest::default()
            };
            let res = ctx
                .client
                .patch_routine(&id, &req)
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Routines(Msg::Patched {
                id,
                prev_enabled,
                result: res,
            }));
        }
        Fx::RunNow { id, who_name } => {
            let res = ctx
                .client
                .run_routine_now(&id)
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            let _ = ctx.tx.send(msg::Msg::Routines(Msg::Ran {
                who_name,
                result: res,
            }));
        }
        Fx::Delete(id) => {
            let res = ctx
                .client
                .delete_routine(&id)
                .await
                .map(|_| ())
                .map_err(|e| e.message);
            let _ = ctx
                .tx
                .send(msg::Msg::Routines(Msg::Deleted { id, result: res }));
        }
    }
}
