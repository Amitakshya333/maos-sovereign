//! Home room: coworker line-up, composer, Needs you / While you were away desk,
//! and Today schedule line (Order 04).

use super::super::canvas::{Canvas, Ink};
use super::super::chrome;
use super::super::face::{self, Mood, Pose};
use super::super::kit;
use super::super::msg::{self, Key, Room};
use super::super::net::Ctx;
use super::super::rows::{self, Mate, RunRow};
use super::super::state::{Conn, DeskState};
use super::super::text;
use chrono::{Datelike, Timelike};

#[derive(Debug, Clone, Default)]
pub struct State {
    /// Highlighted row in the desk list (`None` = composer focused).
    pub selected: Option<usize>,
    /// Cached local clock populated in `enter()`/`poll()` (never read inside `draw()`).
    pub now_unix: i64,
    pub local_hour: f64,
    pub today_ymd: Option<(i32, u32, u32)>,
}

impl State {
    pub fn refresh_clock(&mut self) {
        let now = chrono::Local::now();
        self.now_unix = now.timestamp();
        self.local_hour = f64::from(now.hour()) + f64::from(now.minute()) / 60.0;
        self.today_ymd = Some((now.year(), now.month(), now.day()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    SelectMate(String),
    OpenAsk(String),
    OpenThread(String, String),
    OpenRoutines,
}

#[derive(Debug, Clone)]
pub enum Fx {}

#[derive(Debug, Clone)]
pub enum Msg {}

#[derive(Debug, Clone)]
enum DeskKind {
    Ask(String),
    Live(String, Option<String>),           // (who, thread_id)
    Finished(String, Option<String>, bool), // (who, thread_id, failed)
}

#[derive(Debug, Clone)]
struct DeskRow {
    who: String,
    text: String,
    right: String,
    kind: DeskKind,
}

fn count_words(n: usize) -> String {
    match n {
        0 => "Nothing needs you.".to_owned(),
        1 => "One thing needs you.".to_owned(),
        2 => "Two things need you.".to_owned(),
        3 => "Three things need you.".to_owned(),
        4 => "Four things need you.".to_owned(),
        5 => "Five things need you.".to_owned(),
        6 => "Six things need you.".to_owned(),
        7 => "Seven things need you.".to_owned(),
        8 => "Eight things need you.".to_owned(),
        9 => "Nine things need you.".to_owned(),
        other => format!("{other} things need you."),
    }
}

fn greeting(hour: f64) -> &'static str {
    if hour < 12.0 {
        "Good morning."
    } else if hour < 18.0 {
        "Good afternoon."
    } else {
        "Good evening."
    }
}

fn first_line_plain(s: &str) -> String {
    let first = s.split('\n').next().unwrap_or("").trim();
    let mut out = String::with_capacity(first.len());
    for ch in first.chars() {
        if matches!(ch, '*' | '`' | '~') {
            continue;
        }
        out.push(ch);
    }
    out.replace("[[", "").replace("]]", "").trim().to_owned()
}

fn run_owner(r: &RunRow, s: &DeskState) -> String {
    if let Some(tid) = r.thread_id.as_deref() {
        if let Some(t) = s.data.threads.iter().find(|t| t.thread_id == tid) {
            if !t.who.is_empty() {
                return t.who.clone();
            }
            return rows::infer_coworker_id(&t.title, &s.data.crew);
        }
    }
    rows::infer_coworker_id(&r.prompt, &s.data.crew)
}

fn format_time_label(at: Option<&str>, now_unix: i64) -> String {
    let Some(ts) = at else {
        return String::new();
    };
    if now_unix > 0 {
        rows::ago(ts, now_unix)
    } else {
        rows::clock(ts)
    }
}

fn build_desk_rows(s: &DeskState) -> (Vec<DeskRow>, Vec<DeskRow>, &'static str) {
    let now_unix = s.home.now_unix;
    let mut left = Vec::new();
    // Asks newest first (data.asks is oldest first), at most 4.
    for ask in s.data.asks.iter().rev().take(4) {
        left.push(DeskRow {
            who: ask.who.clone(),
            text: ask.title.clone(),
            right: format_time_label(ask.at.as_deref(), now_unix),
            kind: DeskKind::Ask(ask.id.clone()),
        });
    }
    // Live running jobs.
    for run in s.data.runs.iter().filter(|r| r.is_live()) {
        let who = run_owner(run, s);
        let text = {
            let clean = rows::strip_leading_mention(&run.prompt, &s.data.crew);
            if clean.is_empty() {
                "Working on it".to_owned()
            } else {
                clean
            }
        };
        left.push(DeskRow {
            who: who.clone(),
            text,
            right: format_time_label(run.created_at.as_deref(), now_unix),
            kind: DeskKind::Live(who, run.thread_id.clone()),
        });
    }

    let mut finished: Vec<&RunRow> = s
        .data
        .runs
        .iter()
        .filter(|r| matches!(r.status.as_str(), "completed" | "partial" | "failed"))
        .collect();
    finished.sort_by(|a, b| {
        let ta = a
            .finished_at
            .as_deref()
            .or(a.created_at.as_deref())
            .unwrap_or("");
        let tb = b
            .finished_at
            .as_deref()
            .or(b.created_at.as_deref())
            .unwrap_or("");
        tb.cmp(ta)
    });

    let last_seen_unix = s
        .data
        .last_seen
        .as_deref()
        .and_then(rows::parse_rfc3339_unix);
    let since_seen: Vec<&RunRow> = match last_seen_unix {
        Some(ls) => finished
            .iter()
            .copied()
            .filter(|r| {
                r.finished_at
                    .as_deref()
                    .or(r.created_at.as_deref())
                    .and_then(rows::parse_rfc3339_unix)
                    .is_some_and(|ts| ts > ls)
            })
            .take(4)
            .collect(),
        None => Vec::new(),
    };

    let (chosen, heading): (Vec<&RunRow>, &'static str) = if !since_seen.is_empty() {
        (since_seen, "While you were away")
    } else {
        (finished.into_iter().take(4).collect(), "Finished lately")
    };

    let mut right = Vec::new();
    for run in chosen {
        let who = run_owner(run, s);
        let failed = run.status == "failed";
        let base = {
            let sum = first_line_plain(&run.summary);
            if sum.is_empty() {
                rows::strip_leading_mention(&run.prompt, &s.data.crew)
            } else {
                sum
            }
        };
        let label = if failed {
            format!("Could not finish: {base}")
        } else {
            base
        };
        right.push(DeskRow {
            who: who.clone(),
            text: label,
            right: format_time_label(
                run.finished_at.as_deref().or(run.created_at.as_deref()),
                now_unix,
            ),
            kind: DeskKind::Finished(who, run.thread_id.clone(), failed),
        });
    }

    (left, right, heading)
}

fn open_desk_row(s: &mut DeskState, row: &DeskRow) -> Vec<msg::Fx> {
    match &row.kind {
        DeskKind::Ask(id) => {
            let mut fx = s.go(Room::Inbox, Some(0), None);
            super::inbox::reveal(s, id);
            s.open = true;
            fx.extend(super::inbox::poll(s));
            fx
        }
        DeskKind::Live(who, tid) | DeskKind::Finished(who, tid, _) => {
            if let Some(ref thread_id) = tid {
                super::team::open_thread(s, who, thread_id)
            } else {
                s.talk(who)
            }
        }
    }
}

fn today_routines(s: &DeskState) -> Vec<(f64, String, String)> {
    let Some(today) = s.home.today_ymd else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for r in &s.data.routines {
        if !r.enabled {
            continue;
        }
        let ts_opt = r.next_run_at.as_deref().or(r.last_run_at.as_deref());
        let Some(ts) = ts_opt else {
            continue;
        };
        let Some(unix) = rows::parse_rfc3339_unix(ts) else {
            continue;
        };
        let Some(dt) = chrono::DateTime::from_timestamp(unix, 0) else {
            continue;
        };
        let local = dt.with_timezone(&chrono::Local);
        if (local.year(), local.month(), local.day()) == today {
            let frac = f64::from(local.hour()) + f64::from(local.minute()) / 60.0;
            out.push((frac, r.bot_id.clone(), r.title_sentence.clone()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let loading = !s.data.loaded && matches!(s.data.conn, Conn::Loading);

    let shown_crew: Vec<Mate> = s.data.crew.iter().take(6).cloned().collect();
    if shown_crew.is_empty() {
        let fh = 6.min((h - 8).max(2));
        let fw = fh * 2;
        let fx = (w - fw) / 2;
        let fy = ((h - fh) / 2).max(2);
        let looks = face::looks_for("lead");
        s.faces
            .draw(c, fx, fy, fw, fh, "Ring", looks, s.now, Pose::default());
        let msg = "Ring is turned off in sovereign.toml.";
        let mx = ((w - text::len(msg) as i32) / 2).max(0);
        c.put(mx, fy + fh + 1, msg, tones.muted, Ink::default());
        chrome::hints(c, &[("tab", "next room"), ("ctrl k", "anything")]);
        return;
    }

    if !shown_crew.iter().any(|m| m.id == s.who) {
        s.who = shown_crew[0].id.clone();
    }

    let n = shown_crew.len();
    let at = shown_crew.iter().position(|m| m.id == s.who).unwrap_or(0);
    let top: i32 = if w >= 116 && h >= 36 {
        18
    } else if w >= 84 && h >= 28 {
        14
    } else {
        10
    };
    let rest: i32 = if top == 18 {
        10
    } else if top == 14 {
        8
    } else {
        6
    };
    let gap: i32 = if top == 18 {
        5
    } else if w >= 76 {
        3
    } else {
        2
    };

    for m in &shown_crew {
        let target = if s.who == m.id { top } else { rest } as f64;
        let cur = s.life.size.get(&m.id).copied().unwrap_or(target);
        let next = if s.still || (target - cur).abs() < 0.6 {
            target
        } else {
            cur + (target - cur) * 0.34
        };
        s.life.size.insert(m.id.clone(), next);
    }

    let sizes: Vec<i32> = shown_crew
        .iter()
        .map(|m| {
            let v = s.life.size.get(&m.id).copied().unwrap_or(rest as f64);
            (((v / 2.0) + 0.5).floor() as i32 * 2).clamp(4, top)
        })
        .collect();

    let tw: i32 = sizes.iter().sum::<i32>() + (n.saturating_sub(1) as i32) * gap;
    let fh = top / 2;
    let cw = (if top == 18 { 124 } else { 96 }).min(w - 6).max(24);
    let cx = (w - cw) / 2;
    let two = cw >= 104;
    let bw = 88.min(cw);
    let iw = (bw - 6).max(1) as usize;

    let (left, right, right_head) = build_desk_rows(s);
    let mut visible_items: Vec<&DeskRow> = left.iter().collect();
    if two {
        visible_items.extend(right.iter());
    }
    let has_list = h >= 22;
    let list_rows = if has_list {
        left.len().max(if two { right.len() } else { 0 }).max(1) as i32 + 2
    } else {
        0
    };
    let day_items = if h >= 34 {
        today_routines(s)
    } else {
        Vec::new()
    };
    let day_h = if !day_items.is_empty() { 6 } else { 0 };
    let comp_lines = chrome::input_lines(&s.text, iw).len().min(6) as i32 + i32::from(h >= 28);
    let block = fh + 3 + comp_lines + 3 + 1 + list_rows + day_h;
    let mut y = ((h - block) / 2).max(3);
    let floor = y + fh;

    let mut x = ((w - tw) / 2).max(1);
    for (i, m) in shown_crew.iter().enumerate() {
        let mw = sizes[i];
        let mh = (mw / 2).max(2);
        let on = s.who == m.id;
        let has_ask = s.data.asks.iter().any(|a| a.who == m.id);
        let busy = s.data.has_live_run_for(&m.id);
        let look = if !s.text.is_empty() {
            let dir = (at as isize - i as isize).signum() as f64;
            Some((dir * 0.6, 1.0))
        } else {
            None
        };
        let pose = Pose {
            look,
            mood: if loading { Some(Mood::Sleep) } else { None },
            fade: if on { 0.0 } else { 0.12 },
            ..Pose::default()
        };
        chrome::mascot(
            c,
            s,
            x,
            floor - mh,
            mw,
            mh,
            &m.id,
            pose,
            msg::Act::Home(Act::SelectMate(m.id.clone())),
        );
        let nm = if rest < 8 && !on { "" } else { m.name.as_str() };
        let nx = x + (mw - text::len(nm) as i32) / 2;
        if !nm.is_empty() {
            let col = if on {
                face::name_color(&m.looks, &tones)
            } else {
                tones.muted
            };
            c.put(
                nx,
                floor,
                nm,
                col,
                Ink {
                    bold: on,
                    ..Ink::default()
                },
            );
        }
        let dot_x = if nm.is_empty() {
            x + mw / 2
        } else {
            nx + text::len(nm) as i32 + 1
        };
        if dot_x < c.w - 1 {
            if has_ask {
                c.put(dot_x, floor, "●", tones.warn, Ink::default());
            } else if busy {
                c.put(
                    dot_x,
                    floor,
                    kit::spin(s.now, s.still),
                    tones.accent_text,
                    Ink::default(),
                );
            }
        }
        x += mw + gap;
    }

    let said = chrome::quip(s);
    let selected_role = s.data.mate(&s.who).map(|m| m.role.as_str()).unwrap_or("");
    let sub_line = if loading {
        "Starting…"
    } else if let Some(q) = said {
        q
    } else {
        selected_role
    };
    let sub_col = if said.is_some() {
        tones.text
    } else {
        tones.muted
    };
    let sub_shown = text::cut(sub_line, (w - 4).max(1) as usize);
    c.put(
        ((w - text::len(&sub_shown) as i32) / 2).max(0),
        floor + 1,
        &sub_shown,
        sub_col,
        Ink::default(),
    );

    y = floor + if h >= 28 { 4 } else { 3 };
    let who_id = s.who.clone();
    let comp_bottom = (y + 1 + comp_lines).min(h - 2);
    chrome::composer(
        c,
        s,
        (w - bw) / 2,
        comp_bottom,
        bw,
        Some(&who_id),
        "Hand it off. Come back to an answer.",
    );
    y = comp_bottom + 2;

    if has_list && y + 1 < h - 1 {
        let lw = if two {
            (cw as f64 * 0.52).floor() as i32
        } else {
            cw
        };
        let rx = cx + lw + 4;
        let rule_ch = if c.look.ascii { "-" } else { "─" };
        let vsep_ch = if c.look.ascii { "|" } else { "│" };
        // Clean hairline header rule separating hero/composer from the desk briefing.
        c.put(
            cx,
            y - 1,
            &rule_ch.repeat(cw.max(1) as usize),
            tones.line,
            Ink::default(),
        );
        let hi = greeting(s.home.local_hour);
        let need_str = count_words(s.data.asks.len());
        let need_col = if s.data.asks.is_empty() {
            tones.muted
        } else {
            tones.warn
        };
        c.put(
            cx + 2,
            y,
            hi,
            tones.text,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        c.put(
            cx + 3 + text::len(hi) as i32,
            y,
            &text::cut(&need_str, (lw - text::len(hi) as i32 - 4).max(1) as usize),
            need_col,
            Ink {
                bold: !s.data.asks.is_empty(),
                ..Ink::default()
            },
        );
        if two {
            c.put(
                rx + 2,
                y,
                right_head,
                tones.text2,
                Ink {
                    bold: true,
                    ..Ink::default()
                },
            );
            let div_x = cx + lw + 2;
            for dy in 0..list_rows.min((h - 1 - y).max(0)) {
                c.put(div_x, y + dy, vsep_ch, tones.line, Ink::default());
            }
        }

        if let Some(sel) = s.home.selected {
            if sel >= visible_items.len() {
                s.home.selected = (!visible_items.is_empty()).then(|| visible_items.len() - 1);
            }
        }

        if left.is_empty() {
            c.put(
                cx + 2,
                y + 2,
                "Nothing needs you.",
                tones.muted,
                Ink::default(),
            );
        } else {
            for (i, row) in left.iter().enumerate() {
                let ry = y + 2 + i as i32;
                if ry >= h - 1 {
                    break;
                }
                let on = s.home.selected == Some(i);
                draw_desk_row(c, s, cx, ry, lw, row, on);
            }
        }
        if two {
            let rw = cw - lw - 4;
            for (i, row) in right.iter().enumerate() {
                let ry = y + 2 + i as i32;
                if ry >= h - 1 {
                    break;
                }
                let on = s.home.selected == Some(left.len() + i);
                draw_desk_row(c, s, rx, ry, rw, row, on);
            }
        }
        y += list_rows + 2;
    }

    if !day_items.is_empty() && y + 3 < h - 1 {
        draw_today_line(c, s, cx + 2, y, (cw - 4).max(12), &day_items);
    }

    let mut hint_list: Vec<(&str, &str)> = if s.home.selected.is_some() {
        vec![
            ("↑↓", "move"),
            ("enter", "open"),
            ("esc", "back to writing"),
        ]
    } else {
        let mut hlist = vec![("← →", "choose who"), ("enter", "hand off")];
        if has_list {
            hlist.push(("↓", "what needs you"));
        }
        hlist.push(("tab", "next room"));
        hlist.push(("ctrl k", "anything"));
        hlist
    };
    if hint_list.is_empty() {
        hint_list.push(("ctrl k", "anything"));
    }
    chrome::hints(c, &hint_list);
}

fn draw_desk_row(
    c: &mut Canvas<msg::Act>,
    s: &DeskState,
    x: i32,
    y: i32,
    w: i32,
    row: &DeskRow,
    on: bool,
) {
    let tones = s.tones;
    if on {
        kit::row_bg(c, x, y, w, 1, tones.raised);
        let looks = s
            .data
            .mate(&row.who)
            .map(|m| m.looks)
            .unwrap_or_else(|| face::looks_for(&row.who));
        let bar = if c.look.ascii { "|" } else { "▌" };
        c.put(
            x,
            y,
            bar,
            face::name_color(&looks, &tones),
            Ink {
                bg: if c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii
                {
                    None
                } else {
                    Some(tones.raised)
                },
                ..Ink::default()
            },
        );
    }
    let (mark, mcol) = match row.kind {
        DeskKind::Ask(_) => ("●", tones.warn),
        DeskKind::Live(_, _) => (kit::spin(s.now, s.still), tones.accent_text),
        DeskKind::Finished(_, _, true) => ("×", tones.bad),
        DeskKind::Finished(_, _, false) => ("✓", tones.ok),
    };
    c.put(x + 2, y, mark, mcol, Ink::default());
    let name = s.data.mate_name(&row.who);
    let looks = s
        .data
        .mate(&row.who)
        .map(|m| m.looks)
        .unwrap_or_else(|| face::looks_for(&row.who));
    c.put(
        x + 4,
        y,
        &text::cut(&name, 10),
        face::name_color(&looks, &tones),
        Ink::default(),
    );
    let rw = text::len(&row.right) as i32;
    let tmax = (w - 19 - rw).max(1) as usize;
    c.put(
        x + 15,
        y,
        &text::cut(&row.text, tmax),
        if on { tones.text } else { tones.text2 },
        Ink {
            bold: on,
            ..Ink::default()
        },
    );
    if rw > 0 {
        c.put(x + w - 2 - rw, y, &row.right, tones.muted, Ink::default());
    }
    let act = match &row.kind {
        DeskKind::Ask(id) => msg::Act::Home(Act::OpenAsk(id.clone())),
        DeskKind::Live(who, Some(tid)) | DeskKind::Finished(who, Some(tid), _) => {
            msg::Act::Home(Act::OpenThread(who.clone(), tid.clone()))
        }
        DeskKind::Live(who, None) | DeskKind::Finished(who, None, _) => msg::Act::Talk(who.clone()),
    };
    c.hit(x, y, w, 1, act);
}

fn draw_today_line(
    c: &mut Canvas<msg::Act>,
    s: &DeskState,
    x: i32,
    y: i32,
    w: i32,
    items: &[(f64, String, String)],
) {
    let tones = s.tones;
    let mut min_h = 8i32;
    let mut max_h = 18i32;
    for (h, _, _) in items {
        min_h = min_h.min(h.floor() as i32);
        max_h = max_h.max(h.ceil() as i32);
    }
    let span = (max_h - min_h).max(1) as f64;
    let px = |hr: f64| -> i32 {
        x + ((((hr - min_h as f64) / span) * (w - 1) as f64) + 0.5).floor() as i32
    };
    let bar = "─".repeat(w as usize);
    c.put(x, y, &bar, tones.line, Ink::default());

    let now_h = s.home.local_hour;
    let np = px(now_h).clamp(x, x + w);
    let done_w = (np - x).max(0) as usize;
    if done_w > 0 {
        c.put(x, y, &"─".repeat(done_w), tones.faint, Ink::default());
    }
    if now_h > min_h as f64 && now_h < max_h as f64 {
        c.put(np, y, "┃", tones.accent_text, Ink::default());
        c.put(
            np.saturating_sub(1).min(x + w - 3),
            y - 1,
            "now",
            tones.accent_text,
            Ink::default(),
        );
    }

    let positions: Vec<i32> = items.iter().map(|(hr, _, _)| px(*hr)).collect();
    for (i, (hr, who, title)) in items.iter().enumerate() {
        let p = positions[i];
        let past = now_h > *hr;
        let looks = s
            .data
            .mate(who)
            .map(|m| m.looks)
            .unwrap_or_else(|| face::looks_for(who));
        let col = if past {
            tones.faint
        } else {
            face::name_color(&looks, &tones)
        };
        c.put(p, y, "●", col, Ink::default());

        let next_p = positions.get(i + 1).copied().unwrap_or(x + w);
        let avail = (next_p - p - 1).max(0) as usize;
        if avail >= 4 {
            let hh = hr.floor() as u32;
            let mm = (((hr - hr.floor()) * 60.0) + 0.5).floor() as u32;
            let tstr = format!("{hh:02}:{mm:02}");
            if y + 1 < c.h - 1 {
                c.put(
                    p,
                    y + 1,
                    &text::cut(&tstr, avail),
                    tones.muted,
                    Ink::default(),
                );
            }
            let label = text::cut(title, avail);
            if y + 2 < c.h - 1 {
                c.put(
                    p,
                    y + 2,
                    &label,
                    if past { tones.muted } else { tones.text2 },
                    Ink::default(),
                );
            }
            c.hit(
                p,
                y,
                text::len(&label).max(1) as i32,
                3,
                msg::Act::Home(Act::OpenRoutines),
            );
        }
    }
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    s.home.refresh_clock();
    s.home.selected = None;
    Vec::new()
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    s.home.refresh_clock();
    Vec::new()
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    if !s.text.is_empty() {
        return None;
    }
    let (left, right, _) = build_desk_rows(s);
    let two = (s.size.0 - 6).min(124) >= 104;
    let total = left.len() + if two { right.len() } else { 0 };
    match k {
        Key::Down if total > 0 => {
            s.home.selected = Some(match s.home.selected {
                None => 0,
                Some(i) => (i + 1).min(total - 1),
            });
            Some(Vec::new())
        }
        Key::Up if s.home.selected.is_some() => {
            s.home.selected = match s.home.selected {
                Some(0) | None => None,
                Some(i) => Some(i - 1),
            };
            Some(Vec::new())
        }
        Key::Esc if s.home.selected.is_some() => {
            s.home.selected = None;
            Some(Vec::new())
        }
        Key::Enter => {
            let idx = s.home.selected?;
            let row = if idx < left.len() {
                left.get(idx)?
            } else {
                right.get(idx - left.len())?
            };
            Some(open_desk_row(s, row))
        }
        _ => None,
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::SelectMate(id) => {
            s.who = id.clone();
            s.poke(&id);
            Vec::new()
        }
        Act::OpenAsk(id) => {
            let mut fx = s.go(Room::Inbox, Some(0), None);
            super::inbox::reveal(s, &id);
            s.open = true;
            fx.extend(super::inbox::poll(s));
            fx
        }
        Act::OpenThread(who, tid) => super::team::open_thread(s, &who, &tid),
        Act::OpenRoutines => s.go(Room::Routines, Some(0), None),
    }
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    let (left, right, _) = build_desk_rows(s);
    let two = (s.size.0 - 6).min(124) >= 104;
    let total = left.len() + if two { right.len() } else { 0 };
    if total == 0 {
        return Vec::new();
    }
    let cur = s.home.selected.unwrap_or(0) as isize;
    let next = (cur + d as isize).clamp(0, total as isize - 1) as usize;
    s.home.selected = Some(next);
    Vec::new()
}

pub fn submit(s: &mut DeskState, text: String) -> Vec<msg::Fx> {
    let who = s.who.clone();
    super::start_message(s, &who, text)
}

pub fn apply(_s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {}
}

/// Home never decides on approvals.
pub fn ask(_s: &DeskState) -> Option<String> {
    None
}

pub fn reveal(_s: &mut DeskState, _id: &str) {}

pub fn can_type(_s: &DeskState) -> bool {
    true
}

pub fn place(_s: &DeskState) -> String {
    "home".to_owned()
}

pub async fn run(fx: Fx, _ctx: Ctx) {
    match fx {}
}
