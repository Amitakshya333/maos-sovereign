//! Input handling: keys, paste, click, wheel, decision gate (S1–S7), and slash commands.

use super::chrome;
use super::dive;
use super::msg::{Act, CoreFx, Decision, Fx, Key, Overlay, Room, Tone};
use super::overlays;
use super::rooms;
use super::rows::AskKind;
use super::state::{Conn, DeskState};
use crate::tui::shell::approval_card::{ApprovalTier, ResolvedApprovalAction};
use crate::tui::shell::theme::ThemeId;

const DOUBLE_ESC_WINDOW: f64 = 0.8;
const DOUBLE_CTRL_C_WINDOW: f64 = 2.0;
const CARD_SETTLE_SECS: f64 = 0.6;

/// Central decision gate for `ctrl y` / `ctrl n` and Allow/Deny buttons (S1, S4–S7).
pub fn decide(s: &mut DeskState, yes: bool) -> Vec<Fx> {
    if s.data.conn != Conn::Connected {
        s.say(
            "Not connected. Decisions wait until the daemon answers.",
            Tone::Warn,
        );
        return Vec::new();
    }

    let target = dive::ask(s).or_else(|| room_ask(s));
    let Some(target_id) = target else {
        s.say("Nothing here is waiting for you.", Tone::Info);
        return Vec::new();
    };

    decide_target(s, &target_id, yes)
}

/// Decision gate for an explicit target id (used by `decide` and shell safety tests).
pub fn decide_target(s: &mut DeskState, target_id: &str, yes: bool) -> Vec<Fx> {
    if s.data.conn != Conn::Connected {
        s.say(
            "Not connected. Decisions wait until the daemon answers.",
            Tone::Warn,
        );
        return Vec::new();
    }

    if s.shown_card.as_deref() != Some(target_id) {
        room_reveal(s, target_id);
        s.say("Here is what it is asking. Decide again.", Tone::Info);
        return Vec::new();
    }

    let first_seen = s.first_seen.get(target_id).copied().unwrap_or(s.now);
    if s.now - first_seen < CARD_SETTLE_SECS || s.data.sending_ids.contains(target_id) {
        return Vec::new();
    }

    let Some(ask) = s.data.ask_by_id(target_id).cloned() else {
        let msg = if s.room == Room::Inbox {
            "This was already settled."
        } else {
            "Nothing here is waiting for you."
        };
        s.say(msg, Tone::Info);
        return Vec::new();
    };

    if ask.kind == AskKind::Message {
        if yes {
            s.say(
                "Write an answer below, or press ctrl n to clear it.",
                Tone::Info,
            );
            return Vec::new();
        }
        s.data.sending_ids.insert(target_id.to_owned());
        return vec![Fx::Core(CoreFx::Decide(Decision::DismissMessage {
            item_id: ask.item_id.unwrap_or_else(|| target_id.to_owned()),
        }))];
    }

    let Some(ref card) = ask.card else {
        return Vec::new();
    };

    if yes {
        if s.inbox.editing_draft.is_some() {
            s.say("Finish or cancel editing the draft first (esc).", Tone::Warn);
            return Vec::new();
        }
        if card.is_email_send {
            s.say(
                "Email leaves this device. Type /send to confirm.",
                Tone::Warn,
            );
            return Vec::new();
        }
        if card.tier == ApprovalTier::Strict {
            s.say(
                "This needs more than a key. Type /send to confirm.",
                Tone::Warn,
            );
            return Vec::new();
        }
        if let Some(first_violation) = card.policy_violations.first() {
            s.say(format!("Blocked by policy: {first_violation}"), Tone::Warn);
            return Vec::new();
        }
        if ask.kind == AskKind::Files && rooms::inbox::all_ops_excluded(s, &ask) {
            s.say(
                "Every file is excluded. Press ctrl n to cancel, or include at least one file.",
                Tone::Warn,
            );
            return Vec::new();
        }
    }

    let exclude_ops = if yes && ask.kind == AskKind::Files {
        rooms::inbox::active_exclude_ops(s, &card.approval_id)
    } else {
        Vec::new()
    };

    s.data.sending_ids.insert(card.approval_id.clone());
    let drawn_hash = s
        .data
        .drawn_draft_sha
        .get(&card.approval_id)
        .cloned()
        .flatten()
        .or_else(|| card.draft_sha256.clone());
    vec![Fx::Core(CoreFx::Decide(Decision::Approval {
        action: ResolvedApprovalAction {
            approval_id: card.approval_id.clone(),
            allow: yes,
            draft_sha256: drawn_hash,
        },
        label: ask.title,
        edits: None,
        exclude_ops,
    }))]
}

/// Handle exact `/send` typed manually by the user (S1–S7).
pub fn try_send(s: &mut DeskState, pasted: bool, completed: bool) -> Vec<Fx> {
    if pasted || completed {
        s.say(
            "Pasting cannot send an email. Type /send yourself.",
            Tone::Warn,
        );
        return Vec::new();
    }
    if s.data.conn != Conn::Connected {
        s.say(
            "Not connected. Decisions wait until the daemon answers.",
            Tone::Warn,
        );
        return Vec::new();
    }
    let Some(target_id) = dive::ask(s).or_else(|| room_ask(s)) else {
        s.say("There is no email open to send.", Tone::Warn);
        return Vec::new();
    };
    try_send_target(s, &target_id, pasted, completed)
}

/// `/send` gate for an explicit target id (used by `try_send` and shell safety tests).
pub fn try_send_target(
    s: &mut DeskState,
    target_id: &str,
    pasted: bool,
    completed: bool,
) -> Vec<Fx> {
    if pasted || completed {
        s.say(
            "Pasting cannot send an email. Type /send yourself.",
            Tone::Warn,
        );
        return Vec::new();
    }
    if s.data.conn != Conn::Connected {
        s.say(
            "Not connected. Decisions wait until the daemon answers.",
            Tone::Warn,
        );
        return Vec::new();
    }
    if s.shown_card.as_deref() != Some(target_id) {
        room_reveal(s, target_id);
        s.say("Here is what it is asking. Decide again.", Tone::Info);
        return Vec::new();
    }
    let first_seen = s.first_seen.get(target_id).copied().unwrap_or(s.now);
    if s.now - first_seen < CARD_SETTLE_SECS || s.data.sending_ids.contains(target_id) {
        return Vec::new();
    }
    let Some(ask) = s.data.ask_by_id(target_id).cloned() else {
        s.say("There is no email open to send.", Tone::Warn);
        return Vec::new();
    };
    let Some(card) = ask.card else {
        s.say("There is no email open to send.", Tone::Warn);
        return Vec::new();
    };
    if !(card.is_email_send || card.tier == ApprovalTier::Strict) {
        s.say("There is no email open to send.", Tone::Warn);
        return Vec::new();
    }
    if let Some(first_violation) = card.policy_violations.first() {
        s.say(format!("Blocked by policy: {first_violation}"), Tone::Warn);
        return Vec::new();
    }

    if s.inbox.editing_draft.is_some() {
        s.say("Finish or cancel editing the draft first (esc).", Tone::Warn);
        return Vec::new();
    }
    let drawn_sha = s
        .data
        .drawn_draft_sha
        .get(&card.approval_id)
        .cloned()
        .flatten();
    if drawn_sha.as_deref() != card.draft_sha256.as_deref() || card.draft_sha256.is_none() {
        s.say(
            "The draft changed. Read it again, then type /send.",
            Tone::Warn,
        );
        return Vec::new();
    }

    let edits =
        rooms::inbox::active_draft_edits(s, &card.approval_id, card.draft_sha256.as_deref());
    s.data.sending_ids.insert(card.approval_id.clone());
    vec![Fx::Core(CoreFx::Decide(Decision::Approval {
        action: ResolvedApprovalAction {
            approval_id: card.approval_id,
            allow: true,
            draft_sha256: drawn_sha,
        },
        label: ask.title,
        edits,
        exclude_ops: Vec::new(),
    }))]
}

fn submit_composer(s: &mut DeskState) -> Vec<Fx> {
    let raw = s.text.clone();
    let pasted = s.pasted;
    let completed = s.completed;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let is_send = trimmed == "/send";
    if !is_send {
        s.hist.push(trimmed.to_owned());
    }
    s.clear_text();

    if is_send {
        return try_send(s, pasted, completed);
    }

    // Slash commands: a second `/` in the first word (like `/home/me/file`) is a plain message.
    // Slashes in later arguments (like `/run cargo test crates/x`) remain valid commands.
    if trimmed.starts_with('/') {
        let word = trimmed.split_whitespace().next().unwrap_or(trimmed);
        if !word.strip_prefix('/').is_some_and(|w| w.contains('/')) {
            match word {
                "/quit" => {
                    s.quit = true;
                    return Vec::new();
                }
                "/help" => {
                    s.overlay = Some(Overlay::Help);
                    s.result = 0;
                    return Vec::new();
                }
                "/theme" => {
                    let arg = trimmed.strip_prefix("/theme").unwrap_or("").trim();
                    if let Some(theme_id) = ThemeId::parse(arg) {
                        s.set_theme(theme_id);
                        return vec![Fx::Core(CoreFx::SaveTheme(theme_id))];
                    }
                    s.say(
                        format!("There is no command {trimmed}. Type / to see them."),
                        Tone::Warn,
                    );
                    return Vec::new();
                }
                "/model" => {
                    s.overlay = Some(Overlay::Models);
                    s.query.clear();
                    s.result = 0;
                    return Vec::new();
                }
                "/undo" => return vec![Fx::Core(CoreFx::Undo)],
                "/dry" => {
                    let arg = trimmed.strip_prefix("/dry").unwrap_or("").trim();
                    match arg {
                        "on" => {
                            s.data.dry_run = true;
                            s.say("Dry run is on. Changes will only be shown.", Tone::Info);
                            return Vec::new();
                        }
                        "off" => {
                            s.data.dry_run = false;
                            s.say("Dry run is off.", Tone::Info);
                            return Vec::new();
                        }
                        _ => {
                            s.say(
                                format!("There is no command {trimmed}. Type / to see them."),
                                Tone::Warn,
                            );
                            return Vec::new();
                        }
                    }
                }
                "/stop" => return stop_active_work(s),
                cmd if chrome::slash_for_room(s.room)
                    .iter()
                    .any(|(c, _)| *c == cmd) =>
                {
                    // Valid room-specific slash command (`/new`, `/run`, `/test`, `/explain`, `/fix`).
                }
                _ => {
                    s.say(
                        format!("There is no command {word}. Type / to see them."),
                        Tone::Warn,
                    );
                    return Vec::new();
                }
            }
        }
    }

    match s.room {
        Room::Home => rooms::home::submit(s, trimmed.to_owned()),
        Room::Team => rooms::team::submit(s, trimmed.to_owned()),
        Room::Code => rooms::code::submit(s, trimmed.to_owned()),
        Room::Inbox => rooms::inbox::submit(s, trimmed.to_owned()),
        Room::Routines => rooms::routines::submit(s, trimmed.to_owned()),
        Room::Library => rooms::library::submit(s, trimmed.to_owned()),
        Room::System => rooms::system::submit(s, trimmed.to_owned()),
    }
}

fn stop_active_work(s: &mut DeskState) -> Vec<Fx> {
    if s.room == Room::Team {
        if let Some(tid) = s
            .team
            .selected_thread
            .get(&s.who)
            .and_then(|o| o.as_deref())
        {
            if let Some(run_id) = s
                .team
                .threads
                .get(tid)
                .and_then(|td| {
                    td.runs
                        .iter()
                        .rev()
                        .find(|r| r.is_live() && !r.run_id.is_empty())
                })
                .map(|r| r.run_id.clone())
            {
                return vec![Fx::Core(CoreFx::CancelRun(run_id))];
            }
        }
    }
    if let Some(run) = s.data.runs.iter().find(|r| r.is_live()) {
        return vec![Fx::Core(CoreFx::CancelRun(run.run_id.clone()))];
    }
    s.say("Nothing is running right now.", Tone::Info);
    Vec::new()
}

fn move_cursor_vertical(text: &str, cur: usize, down: bool) -> Option<usize> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for part in text.split('\n') {
        let len = part.chars().count();
        lines.push((start, len));
        start += len + 1;
    }
    if lines.len() <= 1 {
        return None;
    }
    let mut line_idx = lines.len() - 1;
    let mut col = 0usize;
    for (i, &(st, len)) in lines.iter().enumerate() {
        if cur >= st && cur <= st + len {
            line_idx = i;
            col = cur - st;
            break;
        }
    }
    let target_idx = if down {
        if line_idx + 1 >= lines.len() {
            return None;
        }
        line_idx + 1
    } else {
        if line_idx == 0 {
            return None;
        }
        line_idx - 1
    };
    let (target_start, target_len) = lines[target_idx];
    Some(target_start + col.min(target_len))
}

pub fn key(s: &mut DeskState, k: Key) -> Vec<Fx> {
    s.wake();

    // When the Code terminal has keyboard focus (F6), every key except F6 goes straight to it.
    if s.overlay.is_none() && s.room == Room::Code && s.code.pty.focused {
        return rooms::code::key(s, &k).unwrap_or_default();
    }

    // Quit / clear shortcuts always checked first.
    match k {
        Key::Ctrl('q') => {
            s.quit = true;
            return Vec::new();
        }
        Key::Ctrl('c') => {
            if !s.text.is_empty() {
                s.clear_text();
                return Vec::new();
            }
            if s.now - s.life.ctrl_c_at < DOUBLE_CTRL_C_WINDOW {
                s.quit = true;
            } else {
                s.life.ctrl_c_at = s.now;
                s.say("Press ctrl c again to leave.", Tone::Info);
            }
            return Vec::new();
        }
        _ => {}
    }

    // 1. Overlay gets first chance.
    if s.overlay.is_some() {
        return overlays::handle_key(s, &k);
    }

    // 2. Dive panel gets second chance.
    if let Some(fx) = dive::key(s, &k) {
        return fx;
    }

    // 3. Global keys.
    match k {
        Key::Esc if s.dive.is_open() => {
            if s.now - s.life.esc_at < DOUBLE_ESC_WINDOW {
                s.life.esc_at = -9.0;
                return Vec::new();
            }
            s.life.esc_at = s.now;
            return Vec::new();
        }
        Key::Ctrl('k') => {
            s.overlay = Some(Overlay::Search);
            s.search_files_only = false;
            s.query.clear();
            s.result = 0;
            return Vec::new();
        }
        Key::Ctrl('p') => {
            s.overlay = Some(Overlay::Search);
            s.search_files_only = s.room == Room::Code;
            s.query.clear();
            s.result = 0;
            return Vec::new();
        }
        Key::Ctrl('t') => {
            let next = s.theme.next();
            s.set_theme(next);
            return vec![Fx::Core(CoreFx::SaveTheme(next))];
        }
        Key::Ctrl('r') => {
            if s.room == Room::Routines {
                if let Some(fx) = rooms::routines::key(s, &k) {
                    return fx;
                }
            }
            return vec![Fx::Core(CoreFx::Refresh), Fx::Core(CoreFx::RefreshSlow)];
        }
        Key::F(2) => {
            s.details = !s.details;
            return Vec::new();
        }
        Key::Ctrl('\\') => {
            s.side = !s.side;
            return Vec::new();
        }
        Key::F(3) => {
            s.mouse = !s.mouse;
            let msg = if s.mouse {
                "Clicks and wheel are back on."
            } else {
                "Drag to select text. F3 when you are done."
            };
            s.say(msg, Tone::Info);
            return vec![Fx::Core(CoreFx::SavePref(
                "mouse",
                if s.mouse { "true" } else { "false" }.to_owned(),
            ))];
        }
        Key::F(4) => {
            if !s.data.local || !s.data.dive_enabled {
                s.say(
                    "Dive is only available on this computer when enabled.",
                    Tone::Warn,
                );
            } else {
                s.say("Dive panel is coming with the next build.", Tone::Info);
            }
            return Vec::new();
        }
        Key::Ctrl('g') => {
            let mut fx = Vec::new();
            if s.room != Room::Library {
                fx = s.go(Room::Library, Some(0), None);
            }
            s.data.vault_graph_open = !s.data.vault_graph_open;
            return fx;
        }
        Key::Ctrl('x') => return stop_active_work(s),
        Key::Ctrl('y') => return decide(s, true),
        Key::Ctrl('n') => return decide(s, false),
        Key::CtrlUp | Key::CtrlDown => {
            let ids: Vec<String> = s.data.crew.iter().map(|m| m.id.clone()).collect();
            if !ids.is_empty() {
                let idx = ids.iter().position(|id| id == &s.who).unwrap_or(0) as isize;
                let delta = if k == Key::CtrlUp { -1 } else { 1 };
                let next = (idx + delta).rem_euclid(ids.len() as isize) as usize;
                return s.talk(&ids[next]);
            }
            return Vec::new();
        }
        Key::Alt(d) => {
            if let Some(room) = Room::from_alt_digit(d) {
                return s.go(room, None, None);
            }
        }
        Key::Esc => {
            if !s.text.is_empty() {
                s.clear_text();
            } else if s.open {
                s.open = false;
            } else if s.scroll != 0 {
                s.scroll = 0;
            } else if s.room != Room::Home {
                return s.go(Room::Home, None, None);
            }
            return Vec::new();
        }
        _ => {}
    }

    // 4. Completion popup.
    let pop = chrome::pop_items(s);
    if !pop.is_empty() {
        match k {
            Key::Up => {
                s.pop = (s.pop + pop.len() - 1) % pop.len();
                return Vec::new();
            }
            Key::Down => {
                s.pop = (s.pop + 1) % pop.len();
                return Vec::new();
            }
            Key::Tab | Key::Enter => {
                let sel = s.pop.min(pop.len() - 1);
                apply_popup_item(s, &pop[sel]);
                return Vec::new();
            }
            _ => {}
        }
    }

    // 5. Room gets next chance.
    let room_res = match s.room {
        Room::Home => rooms::home::key(s, &k),
        Room::Team => rooms::team::key(s, &k),
        Room::Code => rooms::code::key(s, &k),
        Room::Inbox => rooms::inbox::key(s, &k),
        Room::Routines => rooms::routines::key(s, &k),
        Room::Library => rooms::library::key(s, &k),
        Room::System => rooms::system::key(s, &k),
    };
    if let Some(fx) = room_res {
        return fx;
    }

    // Empty composer navigation & typing-opens-search.
    let can_type = s.can_type();
    if s.text.is_empty() {
        match k {
            Key::Char('?') => {
                s.overlay = Some(Overlay::Help);
                s.result = 0;
                return Vec::new();
            }
            Key::Tab => return s.go(s.room.step(1), None, None),
            Key::BackTab => return s.go(s.room.step(-1), None, None),
            Key::Left | Key::Right => {
                let delta = if k == Key::Left { -1 } else { 1 };
                let tabs = s.room.tabs();
                if !tabs.is_empty() {
                    let cur = s.tab[s.room.idx()] as isize;
                    let next = (cur + delta).rem_euclid(tabs.len() as isize) as usize;
                    return s.go(s.room, Some(next), None);
                }
                if s.room == Room::Home && !s.data.crew.is_empty() {
                    let ids: Vec<String> = s.data.crew.iter().map(|m| m.id.clone()).collect();
                    let idx = ids.iter().position(|id| id == &s.who).unwrap_or(0) as isize;
                    let next = (idx + delta).rem_euclid(ids.len() as isize) as usize;
                    s.who = ids[next].clone();
                }
                return Vec::new();
            }
            Key::Char(ch) if !can_type && ch > ' ' => {
                s.overlay = Some(Overlay::Search);
                s.search_files_only = false;
                s.query = ch.to_string();
                s.result = 0;
                return Vec::new();
            }
            _ => {}
        }
    }

    if !can_type {
        return Vec::new();
    }

    // 6. Composer editing.
    let n = s.text_len_chars();
    match k {
        Key::Enter => submit_composer(s),
        Key::NewLine => {
            s.edit(s.cur, s.cur, "\n");
            Vec::new()
        }
        Key::Backspace => {
            if s.cur > 0 {
                s.edit(s.cur - 1, s.cur, "");
            }
            Vec::new()
        }
        Key::Delete => {
            if s.cur < n {
                s.edit(s.cur, s.cur + 1, "");
            }
            Vec::new()
        }
        Key::DeleteWord => {
            let start = s.word_left();
            s.edit(start, s.cur, "");
            Vec::new()
        }
        Key::Ctrl('u') => {
            s.edit(0, s.cur, "");
            Vec::new()
        }
        Key::Up => {
            if s.text.contains('\n') {
                if let Some(next_cur) = move_cursor_vertical(&s.text, s.cur, false) {
                    s.cur = next_cur;
                }
            } else if !s.hist.is_empty() && (s.text.is_empty() || s.hist_at.is_some()) {
                let next_idx = match s.hist_at {
                    None => s.hist.len() - 1,
                    Some(0) => 0,
                    Some(i) => i - 1,
                };
                s.text = s.hist[next_idx].clone();
                s.cur = s.text.chars().count();
                s.pop = 0;
                s.pasted = false;
                s.completed = false;
                s.hist_at = Some(next_idx);
            }
            Vec::new()
        }
        Key::Down => {
            if s.text.contains('\n') {
                if let Some(next_cur) = move_cursor_vertical(&s.text, s.cur, true) {
                    s.cur = next_cur;
                }
            } else if let Some(at) = s.hist_at {
                if at + 1 < s.hist.len() {
                    let next_idx = at + 1;
                    s.text = s.hist[next_idx].clone();
                    s.cur = s.text.chars().count();
                    s.pop = 0;
                    s.pasted = false;
                    s.completed = false;
                    s.hist_at = Some(next_idx);
                } else {
                    s.clear_text();
                }
            }
            Vec::new()
        }
        Key::Left => {
            s.cur = s.cur.saturating_sub(1);
            Vec::new()
        }
        Key::Right => {
            s.cur = (s.cur + 1).min(n);
            Vec::new()
        }
        Key::CtrlLeft => {
            s.cur = s.word_left();
            Vec::new()
        }
        Key::Home | Key::Ctrl('a') => {
            s.cur = 0;
            Vec::new()
        }
        Key::End | Key::Ctrl('e') => {
            s.cur = n;
            Vec::new()
        }
        Key::Char(ch) if ch >= ' ' => {
            let mut buf = [0u8; 4];
            let part = ch.encode_utf8(&mut buf);
            s.edit(s.cur, s.cur, part);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn apply_popup_item(s: &mut DeskState, item: &super::msg::PopupItem) {
    s.text = item.put.clone();
    s.cur = s.text.chars().count();
    s.pop = 0;
    if item.completes_send {
        s.completed = true;
    }
}

/// Paste routing that returns effects when the Code terminal holds focus (`F6`).
pub fn paste_fx(s: &mut DeskState, raw: &str) -> Vec<Fx> {
    if s.overlay.is_none() && s.room == Room::Code && s.code.pty.focused {
        s.wake();
        return rooms::code::paste(s, raw);
    }
    paste(s, raw);
    Vec::new()
}

/// Paste never submits; cleans control chars, keeps newlines, marks `pasted = true` (S2).
pub fn paste(s: &mut DeskState, raw: &str) {
    s.wake();
    if s.overlay.is_some() || !s.can_type() {
        return;
    }
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let clean: String = normalized
        .chars()
        .map(|ch| if ch == '\n' || ch >= ' ' { ch } else { ' ' })
        .collect();
    if clean.is_empty() {
        return;
    }
    s.edit(s.cur, s.cur, &clean);
    s.pasted = true;
    let count = clean.chars().count();
    if count > 80 {
        s.say(
            format!("Pasted {count} characters. Enter sends."),
            Tone::Info,
        );
    }
}

pub fn click(s: &mut DeskState, x: i32, y: i32) -> Vec<Fx> {
    s.wake();
    s.life.gaze = Some(super::state::Gaze { x, y, t: s.now });
    let act = s.last_canvas.as_ref().and_then(|c| c.at(x, y)).cloned();
    if let Some(a) = act {
        return apply_act(s, a);
    }
    if s.overlay.is_some() {
        s.overlay = None;
        s.search_files_only = false;
    }
    Vec::new()
}

pub fn wheel(s: &mut DeskState, delta: i32) -> Vec<Fx> {
    s.wake();
    if s.overlay == Some(Overlay::Search) || s.overlay == Some(Overlay::Models) {
        if delta < 0 {
            s.result = s.result.saturating_sub(delta.unsigned_abs() as usize);
        } else {
            s.result = s.result.saturating_add(delta as usize);
        }
        return Vec::new();
    }
    match s.room {
        Room::Home => rooms::home::wheel(s, delta),
        Room::Team => rooms::team::wheel(s, delta),
        Room::Code => rooms::code::wheel(s, delta),
        Room::Inbox => rooms::inbox::wheel(s, delta),
        Room::Routines => rooms::routines::wheel(s, delta),
        Room::Library => rooms::library::wheel(s, delta),
        Room::System => rooms::system::wheel(s, delta),
    }
}

pub fn apply_act(s: &mut DeskState, act: Act) -> Vec<Fx> {
    match act {
        Act::Go(room) => s.go(room, None, None),
        Act::Tab(room, tab) => s.go(room, Some(tab), None),
        Act::Talk(who) => s.talk(&who),
        Act::Open(ov) => {
            s.overlay = Some(ov);
            s.query.clear();
            s.result = 0;
            Vec::new()
        }
        Act::CloseOverlay => {
            s.overlay = None;
            s.search_files_only = false;
            Vec::new()
        }
        Act::PickResult(i) => overlays::apply_palette_item(s, i),
        Act::PickPopup(i) => {
            if let Some(item) = s.popup.as_ref().and_then(|p| p.items.get(i)).cloned() {
                apply_popup_item(s, &item);
            }
            Vec::new()
        }
        Act::Allow => decide(s, true),
        Act::Deny => decide(s, false),
        Act::SayTypeSend => {
            s.say(
                "Type /send in the box below. A click cannot send an email.",
                Tone::Info,
            );
            Vec::new()
        }
        Act::ScrollTo(y) => {
            s.scroll = y.max(0);
            Vec::new()
        }
        Act::ScrollEnd => {
            s.scroll = 0;
            Vec::new()
        }
        Act::Poke(id) => {
            s.poke(&id);
            Vec::new()
        }
        Act::Select(_) | Act::Nothing => Vec::new(),
        Act::OpenAsk(id) => {
            let mut fx = s.go(Room::Inbox, Some(0), None);
            rooms::inbox::reveal(s, &id);
            s.open = true;
            fx.extend(rooms::inbox::poll(s));
            fx
        }
        Act::OpenDive => {
            if !s.data.local || !s.data.dive_enabled {
                s.say(
                    "Dive is only available on this computer when enabled.",
                    Tone::Warn,
                );
            } else {
                s.say("Dive panel is coming with the next build.", Tone::Info);
            }
            Vec::new()
        }
        Act::Home(a) => rooms::home::act(s, a),
        Act::Team(a) => rooms::team::act(s, a),
        Act::Code(a) => rooms::code::act(s, a),
        Act::Inbox(a) => rooms::inbox::act(s, a),
        Act::Library(a) => rooms::library::act(s, a),
        Act::Routines(a) => rooms::routines::act(s, a),
        Act::System(a) => rooms::system::act(s, a),
        Act::Dive(a) => dive::act(s, a),
    }
}

fn room_ask(s: &DeskState) -> Option<String> {
    match s.room {
        Room::Home => rooms::home::ask(s),
        Room::Team => rooms::team::ask(s),
        Room::Code => rooms::code::ask(s),
        Room::Inbox => rooms::inbox::ask(s),
        Room::Routines => rooms::routines::ask(s),
        Room::Library => rooms::library::ask(s),
        Room::System => rooms::system::ask(s),
    }
}

fn room_reveal(s: &mut DeskState, id: &str) {
    match s.room {
        Room::Home => rooms::home::reveal(s, id),
        Room::Team => rooms::team::reveal(s, id),
        Room::Code => rooms::code::reveal(s, id),
        Room::Inbox => rooms::inbox::reveal(s, id),
        Room::Routines => rooms::routines::reveal(s, id),
        Room::Library => rooms::library::reveal(s, id),
        Room::System => rooms::system::reveal(s, id),
    }
}
