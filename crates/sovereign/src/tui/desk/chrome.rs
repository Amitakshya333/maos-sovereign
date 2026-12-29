//! Shared chrome: top bar, island, hints, composer, completion popup, mascot, and quips.

use super::canvas::{Canvas, Ink, Rgb};
use super::face::{self, Mood, Pose};
use super::kit;
use super::msg::{Act, Overlay, Popup, PopupItem, Room, Tone};
use super::state::{Conn, DeskState};
use super::text;
use super::tone::mix;
use sovereign_types::NetStatus;

pub const SLASH_TEAM: &[(&str, &str)] = &[
    ("/new", "Start a new thread"),
    ("/undo", "Undo the last change"),
    ("/model", "Pick a model"),
    ("/dry on", "Show what would happen, change nothing"),
    ("/dry off", "Make real changes again"),
    ("/stop", "Stop the current work"),
];

pub const SLASH_CODE: &[(&str, &str)] = &[
    ("/new", "Start a clean session"),
    ("/run", "Run a command here"),
    ("/test", "Run the tests"),
    ("/explain", "Explain the open file"),
    ("/fix", "Fix the current problems"),
];

pub const SLASH_INBOX: &[(&str, &str)] = &[
    ("/send", "Send the email you are looking at"),
    ("/undo", "Undo the last change"),
];

pub const HIDDEN_COMMANDS: &[&str] = &[
    "/quit",
    "/help",
    "/theme dark",
    "/theme light",
    "/theme high-contrast",
];

pub fn slash_for_room(room: Room) -> &'static [(&'static str, &'static str)] {
    match room {
        Room::Code => SLASH_CODE,
        Room::Inbox => SLASH_INBOX,
        _ => SLASH_TEAM,
    }
}

pub fn quip_for(id: &str, count: usize) -> &'static str {
    if count >= 4 {
        return "All right, all right. What do you need?";
    }
    let list: [&str; 3] = match id {
        "lead" | "ring" => [
            "Who should we put on it?",
            "I have the whole team here.",
            "Say the word.",
        ],
        "analyst" => [
            "Give me something to compare.",
            "I checked it twice.",
            "The numbers hold. So far.",
        ],
        "doc-writer" | "writer" => [
            "First draft or final?",
            "I can make that shorter.",
            "Who is it for?",
        ],
        "librarian" => [
            "I know where that is.",
            "With the source, always.",
            "Quietly, please.",
        ],
        "inspector" | "monitor" => [
            "Nothing moved. I looked.",
            "Still watching.",
            "All quiet here.",
        ],
        "engineer" => [
            "Let me run it and see.",
            "Tested twice.",
            "I will isolate it.",
        ],
        "dive" => ["Which window?", "I ask before I click.", "Hands ready."],
        _ => ["Ready.", "What do you need?", "On it when you are."],
    };
    list[count.saturating_sub(1) % 3]
}

pub fn quip(s: &DeskState) -> Option<&'static str> {
    let p = s.life.poke.as_ref()?;
    if s.now - p.t < 2.4 {
        Some(quip_for(&p.id, p.n))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn mascot(
    c: &mut Canvas<Act>,
    s: &mut DeskState,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: &str,
    mut pose: Pose,
    act: Act,
) {
    let name = s.data.mate_name(id);
    let looks = s
        .data
        .mate(id)
        .map(|m| m.looks)
        .unwrap_or_else(|| face::looks_for(id));
    let busy = s.data.has_live_run_for(id);

    if let Some(gz) = s.life.gaze.filter(|g| s.now - g.t < 1.8) {
        let lx = ((gz.x - x - w / 2) as f64 / 16.0).clamp(-1.0, 1.0);
        let ly = ((gz.y - y - h / 2) as f64 / 7.0).clamp(-1.0, 1.0);
        pose.look = Some((lx, ly));
    } else if busy && pose.look.is_none() {
        pose.look = Some(((s.now * 2.4).sin(), 0.6));
    }

    if s.asleep() && !busy {
        pose.mood = Some(Mood::Sleep);
        let step = ((s.now + x as f64).floor() as i64).rem_euclid(3) as i32;
        if step != 0 {
            c.put(x + w - 1, y + step - 1, "z", c.tones.muted, Ink::default());
        }
    } else if s.now - s.life.woke0 < 0.5 {
        pose.mood = Some(Mood::Wow);
    }

    let (pmood, pup, plook) = s.poke_mood(id);
    if pmood.is_some() {
        pose.mood = pmood;
    }
    if plook.is_some() {
        pose.look = plook;
    }
    if !s.still && pup > 0.0 {
        pose.up = pup;
    }
    pose.still = s.still;

    s.faces.draw(c, x, y, w, h, &name, looks, s.now, pose);
    c.hit(x, y, w, h, act);
}

#[derive(Debug, Clone)]
pub struct InputLine {
    pub s: String,
    pub start: usize, // char index
    pub len_chars: usize,
}

pub fn input_lines(input: &str, max_cols: usize) -> Vec<InputLine> {
    let w = max_cols.max(1);
    let mut out = Vec::new();
    let mut char_pos = 0usize;
    for raw in input.split('\n') {
        let chars: Vec<char> = raw.chars().collect();
        if chars.is_empty() {
            out.push(InputLine {
                s: String::new(),
                start: char_pos,
                len_chars: 0,
            });
            char_pos += 1;
            continue;
        }
        let mut i = 0usize;
        while i < chars.len() {
            let mut seg = String::new();
            let mut used = 0usize;
            let seg_start = char_pos + i;
            let mut seg_chars = 0usize;
            while i < chars.len() {
                let ch = chars[i];
                let cw = text::len(&ch.to_string()).max(1);
                if used > 0 && used + cw > w {
                    break;
                }
                seg.push(ch);
                used += cw;
                i += 1;
                seg_chars += 1;
            }
            out.push(InputLine {
                s: seg,
                start: seg_start,
                len_chars: seg_chars,
            });
        }
        char_pos += chars.len() + 1;
    }
    out
}

pub fn pop_items(s: &DeskState) -> Vec<PopupItem> {
    let before_cursor: String = s.text.chars().take(s.cur).collect();
    if let Some(at_pos) = before_cursor.rfind('@') {
        let preceded_ok = at_pos == 0
            || before_cursor[..at_pos]
                .chars()
                .last()
                .is_some_and(char::is_whitespace);
        let token = &before_cursor[at_pos + 1..];
        if preceded_ok && !token.chars().any(char::is_whitespace) {
            let q = token.to_ascii_lowercase();
            let prefix = &before_cursor[..at_pos];
            let suffix: String = s.text.chars().skip(s.cur).collect();
            let mut items = Vec::new();
            for m in &s.data.crew {
                if m.name.to_ascii_lowercase().starts_with(&q)
                    || m.id.to_ascii_lowercase().starts_with(&q)
                {
                    let put = format!("{prefix}@{} {suffix}", m.name);
                    items.push(PopupItem {
                        who: Some(m.id.clone()),
                        a: m.name.clone(),
                        b: m.role.clone(),
                        put,
                        completes_send: false,
                    });
                }
            }
            for f in &s.data.files {
                if f.name.to_ascii_lowercase().starts_with(&q) {
                    let put = format!("{prefix}@{} {suffix}", f.name);
                    items.push(PopupItem {
                        who: None,
                        a: f.name.clone(),
                        b: "File".to_owned(),
                        put,
                        completes_send: false,
                    });
                }
            }
            items.truncate(8);
            return items;
        }
    }

    if s.text.starts_with('/') && !s.text.chars().any(char::is_whitespace) {
        if s.text[1..].contains('/') {
            // Path like `/home/me/file` is a message, never a slash command.
            return Vec::new();
        }
        let q = s.text.to_ascii_lowercase();
        let mut items = Vec::new();
        for &(cmd, desc) in slash_for_room(s.room) {
            if cmd.starts_with(&q) && cmd != q {
                let is_send = cmd == "/send";
                items.push(PopupItem {
                    who: None,
                    a: cmd.to_owned(),
                    b: desc.to_owned(),
                    put: if is_send {
                        s.text.clone()
                    } else {
                        cmd.to_owned()
                    },
                    completes_send: is_send,
                });
            }
        }
        return items;
    }

    Vec::new()
}

/// Trust text and dot colour read from `data.net` (never `status.net_label`).
pub fn trust_status(s: &DeskState, w: i32) -> (&'static str, String, Rgb) {
    let t = s.tones;
    let (wide, med, col) = match s.data.net.as_ref() {
        Some(NetStatus::Clean) => {
            if s.data.status.audit_ok && !s.data.status.audit_tampered {
                ("on this device · 0 external · audited", "0 external", t.ok)
            } else {
                (
                    "on this device · 0 external · audit broken",
                    "audit broken",
                    t.bad,
                )
            }
        }
        Some(NetStatus::LanScoped(obs)) => {
            let n = obs.len();
            let wide_s = format!("your network · {n} connections");
            let label = if w >= 128 {
                wide_s
            } else if w >= 64 {
                "your network".to_owned()
            } else {
                String::new()
            };
            return ("", label, t.warn);
        }
        Some(NetStatus::Violation(_)) => (
            "external connection found",
            "external connection found",
            t.bad,
        ),
        Some(NetStatus::MonitorError(_)) | None => ("network not checked", "not checked", t.muted),
    };
    let label = if w >= 128 {
        wide
    } else if w >= 64 {
        med
    } else {
        ""
    };
    ("", label.to_owned(), col)
}

#[derive(Debug, Clone)]
pub struct IslandState {
    pub text: String,
    pub col: Rgb,
    pub spinning: bool,
    pub act: Option<Act>,
}

pub fn island_state(s: &DeskState) -> Option<IslandState> {
    let t = s.tones;
    // 1. Toast (3.2 s; warnings 6 s).
    if let Some(ref toast) = s.toast {
        let ttl = if toast.tone == Tone::Warn { 6.0 } else { 3.2 };
        if s.now - toast.at < ttl {
            let col = match toast.tone {
                Tone::Ok => t.ok,
                Tone::Warn => t.warn,
                Tone::Info => t.info,
            };
            return Some(IslandState {
                text: toast.text.clone(),
                col,
                spinning: false,
                act: None,
            });
        }
    }
    // 2. Daemon down.
    if matches!(s.data.conn, Conn::Down(_)) {
        return Some(IslandState {
            text: "The daemon is not running. ctrl r tries again.".to_owned(),
            col: t.bad,
            spinning: false,
            act: None,
        });
    }
    // 3. Reconnecting.
    if matches!(s.data.conn, Conn::Reconnecting) {
        return Some(IslandState {
            text: "Reconnecting…".to_owned(),
            col: t.warn,
            spinning: true,
            act: None,
        });
    }
    // 4. Ask arrived while elsewhere (6 s).
    if let Some((ref id, ref name, at)) = s.life.ask_alert {
        if s.now - at < 6.0 && s.data.ask_by_id(id).is_some() {
            return Some(IslandState {
                text: format!("{name} needs you"),
                col: t.warn,
                spinning: false,
                act: Some(Act::OpenAsk(id.clone())),
            });
        }
    }
    // 5. Somebody working whose thread is not on screen.
    let workers = s.data.live_run_workers();
    if !workers.is_empty() && s.room != Room::Team {
        let text = if workers.len() == 1 {
            format!("{} is working", workers[0])
        } else {
            format!("{} coworkers are working", workers.len())
        };
        return Some(IslandState {
            text,
            col: t.text2,
            spinning: true,
            act: Some(Act::Go(Room::Team)),
        });
    }
    // 6. Last good answer older than 10 s.
    if let Some(ok_at) = s.data.ok_at {
        let age = s.now - ok_at;
        if age > 10.0 {
            return Some(IslandState {
                text: format!("Last update {}s ago", age.floor() as u64),
                col: t.muted,
                spinning: false,
                act: None,
            });
        }
    }
    None
}

pub fn topbar(c: &mut Canvas<Act>, s: &DeskState) {
    let w = c.w;
    let tones = s.tones;
    let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
    let rule_ch = if c.look.ascii { "-" } else { "─" };
    // Crisp hairline divider beneath the top bar (only over untouched cells).
    for i in 0..w {
        if c.cell(i, 1).is_some_and(|cell| cell.ch == ' ') {
            c.put(i, 1, rule_ch, tones.line, Ink::default());
        }
    }
    c.fill(0, 0, w, 1, tones.side);
    c.put(2, 0, "◉", tones.accent_text, Ink::default());
    c.put(
        4,
        0,
        "maos",
        if s.room == Room::Home {
            tones.text
        } else {
            tones.text2
        },
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    if s.room == Room::Home {
        let bar = if c.look.ascii { "=" } else { "━" };
        c.put(2, 1, &bar.repeat(6), tones.accent, Ink::default());
    }
    c.hit(0, 0, 9, 1, Act::Go(Room::Home));

    let waiting = s.waiting_count();
    let mut x = 11i32;
    if w >= 90 {
        for room in Room::TOP {
            let on = s.room == room;
            let name = room.label();
            let badge = if room == Room::Inbox && waiting > 0 {
                format!(" {waiting}")
            } else {
                String::new()
            };
            let cell_w = text::len(name) as i32 + text::len(&badge) as i32 + 2;
            if on && !plain {
                c.fill(x, 0, cell_w, 1, tones.surface);
            }
            c.put(
                x + 1,
                0,
                name,
                if on { tones.text } else { tones.muted },
                Ink {
                    bold: on,
                    bg: if on && !plain {
                        Some(tones.surface)
                    } else {
                        None
                    },
                    ..Ink::default()
                },
            );
            if !badge.is_empty() {
                c.put(
                    x + 1 + text::len(name) as i32,
                    0,
                    &badge,
                    tones.warn,
                    Ink {
                        bold: true,
                        bg: if on && !plain {
                            Some(tones.surface)
                        } else {
                            None
                        },
                        ..Ink::default()
                    },
                );
            }
            if on {
                let bar = if c.look.ascii { "=" } else { "━" };
                c.put(
                    x + 1,
                    1,
                    &bar.repeat((cell_w - 2).max(1) as usize),
                    tones.accent,
                    Ink::default(),
                );
            }
            c.hit(x, 0, cell_w, 1, Act::Go(room));
            x += cell_w + 1;
        }
    } else {
        x = c.put(
            x,
            0,
            s.room.label(),
            tones.text,
            Ink {
                bold: true,
                ..Ink::default()
            },
        ) + 2;
        if waiting > 0 {
            x = c.put(
                x,
                0,
                &format!("{waiting} need you"),
                tones.warn,
                Ink::default(),
            ) + 2;
        }
    }

    let (_, trust, dot_col) = trust_status(s, w);
    let mut r = w - text::len(&trust) as i32 - 2;
    if !trust.is_empty() {
        c.put(r, 0, &trust, tones.muted, Ink::default());
        c.put(r - 2, 0, "●", dot_col, Ink::default());
        r -= 4;
    }

    if w >= 140 {
        if let (Some(used), Some(total)) = (s.data.status.vram_used_mb, s.data.status.vram_total_mb)
        {
            if total > 0 {
                let gb = format!(
                    "{:.1}/{:.1} GB",
                    used as f64 / 1024.0,
                    total as f64 / 1024.0
                );
                let seg_w = 7 + text::len(&gb) as i32;
                r -= seg_w;
                let ratio = (used as f64 / total as f64).clamp(0.0, 1.0);
                let meter_col = if plain {
                    tones.text2
                } else if ratio >= 0.90 {
                    tones.bad
                } else if ratio >= 0.78 {
                    tones.warn
                } else {
                    tones.accent_text
                };
                kit::meter(c, r, 0, 6, ratio, meter_col, tones.raised);
                c.put(r + 7, 0, &gb, tones.muted, Ink::default());
            }
        }
    }

    if let Some(isl) = island_state(s) {
        let room_w = r - x - 3;
        let need_w = text::len(&isl.text) as i32 + 6;
        let wide = room_w >= need_w;
        let y = if wide { 0 } else { 1 };
        let iw = need_w.min((w - 4).max(6));
        let ix = if wide {
            x + ((room_w - iw) / 2).max(0) + 1
        } else {
            ((w - iw) / 2).max(0)
        };
        c.fill(ix, y, iw, 1, tones.hover);
        let mark = if isl.spinning {
            kit::spin(s.now, s.still)
        } else {
            "●"
        };
        c.put(ix + 2, y, mark, isl.col, Ink::default());
        let clipped = text::cut(&isl.text, (iw - 5).max(0) as usize);
        c.put(ix + 4, y, &clipped, tones.text, Ink::default());
        if let Some(act) = isl.act {
            c.hit(ix, y, iw, 1, act);
        }
    }
}

pub fn hints(c: &mut Canvas<Act>, list: &[(&str, &str)]) {
    let y = c.h - 1;
    let tones = c.tones;
    let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
    if !plain {
        c.fill(0, y, c.w, 1, tones.side);
    }
    let mut x = 2i32;
    let help_bg = if plain { None } else { Some(tones.raised) };
    c.put(
        c.w - 9,
        y,
        " ? keys ",
        tones.text2,
        Ink {
            bold: true,
            bg: help_bg,
            ..Ink::default()
        },
    );
    c.hit(c.w - 10, y, 10, 1, Act::Open(Overlay::Help));
    for (k, l) in list {
        if x + text::len(k) as i32 + text::len(l) as i32 + 5 > c.w - 11 {
            break;
        }
        x = c.put(
            x,
            y,
            k,
            tones.text2,
            Ink {
                bold: true,
                ..Ink::default()
            },
        ) + 1;
        x = c.put(x, y, l, tones.muted, Ink::default()) + 3;
    }
}

/// Draw the composer bar anchored at `bottom`, returning its top row `y`.
/// Also populates `s.popup` so `draw_popup` can render completions above it after the room.
#[allow(clippy::too_many_arguments)]
pub fn composer(
    c: &mut Canvas<Act>,
    s: &mut DeskState,
    x: i32,
    bottom: i32,
    w: i32,
    who: Option<&str>,
    hint: &str,
) -> i32 {
    let tones = s.tones;
    let ring_off = !s.data.ring_on && matches!(s.room, Room::Home | Room::Team | Room::Inbox);
    let iw = (w - 6).max(1) as usize;
    let lines = input_lines(&s.text, iw);
    let show_start = lines.len().saturating_sub(6);
    let show = &lines[show_start..];
    let air = if c.h >= 28 { 1 } else { 0 };
    let h = show.len() as i32 + 3 + air;
    let y = bottom - h + 1;

    let accent = if ring_off {
        tones.muted
    } else if let Some(id) = who {
        let looks = s
            .data
            .mate(id)
            .map(|m| m.looks)
            .unwrap_or_else(|| face::looks_for(id));
        face::name_color(&looks, &tones)
    } else {
        tones.accent
    };

    let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
    let border_col = if ring_off || plain {
        tones.line
    } else {
        mix(tones.line, accent, 0.35)
    };
    kit::soft_border(c, x, y, w, h, tones.raised, border_col);
    let left_bar = if c.look.ascii { "|" } else { "┃" };
    let tl_bar = if c.look.ascii { "+" } else { "╭" };
    let bl_bar = if c.look.ascii { "+" } else { "╰" };
    // Match kit::soft_border's border background (None / canvas) so corners do not notch.
    if !plain {
        c.put(x, y, tl_bar, accent, Ink::default());
        c.put(x, y + h - 1, bl_bar, accent, Ink::default());
    }
    for j in 1..(h - 1) {
        c.put(x, y + j, left_bar, accent, Ink::default());
    }

    if ring_off {
        let msg = text::cut("Ring is turned off in sovereign.toml.", iw);
        c.put(x + 3, y + 1, &msg, tones.muted, Ink::default());
    } else if s.text.is_empty() {
        c.put(
            x + 3,
            y + 1,
            " ",
            tones.canvas,
            Ink {
                bg: Some(accent),
                ..Ink::default()
            },
        );
        let msg = text::cut(hint, iw.saturating_sub(3));
        c.put(x + 5, y + 1, &msg, tones.muted, Ink::default());
    } else {
        for (j, l) in show.iter().enumerate() {
            c.put(x + 3, y + 1 + j as i32, &l.s, tones.text, Ink::default());
            let rel = s.cur.saturating_sub(l.start);
            let on_this_line = s.cur >= l.start
                && rel <= l.len_chars
                && (rel < l.len_chars
                    || j + 1 == show.len()
                    || show.get(j + 1).is_some_and(|nx| nx.start > s.cur));
            if on_this_line {
                let prefix_cols: usize =
                    l.s.chars()
                        .take(rel)
                        .map(|ch| text::len(&ch.to_string()).max(1))
                        .sum();
                let ch_under =
                    l.s.chars()
                        .nth(rel)
                        .map(|ch| ch.to_string())
                        .unwrap_or_else(|| " ".to_owned());
                c.put(
                    x + 3 + prefix_cols as i32,
                    y + 1 + j as i32,
                    &ch_under,
                    tones.canvas,
                    Ink {
                        bg: Some(accent),
                        ..Ink::default()
                    },
                );
            }
        }
    }

    let mut cx = x + 3;
    let my = y + h - 2;
    if let Some(id) = who {
        let name = s.data.mate_name(id);
        cx = c.put(
            cx,
            my,
            &name,
            accent,
            Ink {
                bold: true,
                ..Ink::default()
            },
        ) + 2;
    }
    let meta = s.data.model_label();
    let max_meta = (w - (cx - x) - 16).max(0) as usize;
    let meta_shown = text::cut(&meta, max_meta);
    let meta_end = c.put(cx, my, &meta_shown, tones.muted, Ink::default());
    if !meta_shown.is_empty() {
        c.hit(
            cx,
            my,
            text::len(&meta_shown) as i32,
            1,
            Act::Open(Overlay::Models),
        );
    }
    if s.data.dry_run {
        c.put(
            meta_end + 2,
            my,
            "dry run",
            tones.warn,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
    }

    let working = s.room == Room::Team && s.data.runs.iter().any(|r| r.is_live());
    let right = if working {
        "ctrl x stop"
    } else if !s.text.is_empty() && !ring_off {
        "enter send"
    } else {
        ""
    };
    if !right.is_empty() {
        c.put(
            x + w - text::len(right) as i32 - 3,
            my,
            right,
            tones.muted,
            Ink::default(),
        );
    }
    c.hit(x, y, w, h, Act::Nothing);

    c.popup_anchor = None;
    if !ring_off {
        let items = pop_items(s);
        if !items.is_empty() {
            s.popup = Some(Popup { items });
            c.popup_anchor = Some((x, y, w));
        }
    }
    y
}

fn draw_popup_now(c: &mut Canvas<Act>, s: &mut DeskState, x: i32, anchor_y: i32, max_w: i32) {
    let Some(ref popup) = s.popup else {
        return;
    };
    let count = popup.items.len();
    if count == 0 {
        return;
    }
    let tones = s.tones;
    let pop_sel = s.pop.min(count - 1);
    s.pop = pop_sel;
    let ph = count as i32 + 2;
    let py = (anchor_y - ph).max(1);
    let pw = max_w.clamp(20, 66);
    kit::soft_border(
        c,
        x,
        py,
        pw,
        ph,
        tones.hover,
        mix(tones.line, tones.accent, 0.3),
    );
    for (i, p) in popup.items.iter().enumerate() {
        let on = i == pop_sel;
        let bg = if on { tones.bubble } else { tones.hover };
        let row_y = py + 1 + i as i32;
        c.fill(x + 1, row_y, (pw - 2).max(1), 1, bg);
        if let Some(ref who) = p.who {
            let looks = s
                .data
                .mate(who)
                .map(|m| m.looks)
                .unwrap_or_else(|| face::looks_for(who));
            c.put(
                x + 2,
                row_y,
                "●",
                face::name_color(&looks, &tones),
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
        }
        let fg_a = if on { tones.bubble_ink } else { tones.text };
        let fg_b = if on {
            mix(tones.bubble, tones.bubble_ink, 0.78)
        } else {
            tones.muted
        };
        c.put(
            x + 4,
            row_y,
            &text::cut(&p.a, (pw - 8).max(1) as usize),
            fg_a,
            Ink {
                bold: true,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        let b_col = 16.max(text::len(&p.a) as i32 + 6);
        let b_max = (pw - b_col - 2).max(0) as usize;
        if b_max > 0 {
            c.put(
                x + b_col,
                row_y,
                &text::cut(&p.b, b_max),
                fg_b,
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
        }
        c.hit(x, row_y, pw, 1, Act::PickPopup(i));
    }
}

/// Draw the completion popup once above the composer anchor after room drawing finishes.
pub fn draw_popup(c: &mut Canvas<Act>, s: &mut DeskState) {
    if let Some(ref popup) = s.popup {
        if popup.items.is_empty() {
            return;
        }
        let (px, py, pw) = c.popup_anchor.unwrap_or_else(|| {
            let pw = (c.w - 6).clamp(20, 66);
            let px = ((c.w - pw) / 2).max(2);
            let py = (c.h - 6).max(2);
            (px, py, pw)
        });
        draw_popup_now(c, s, px, py, pw);
    }
}
