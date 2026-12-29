//! Overlays: Search (`ctrl k` / `ctrl p`), Models picker, and Help (`?`).

use super::canvas::{Canvas, Ink};
use super::face;
use super::kit;
use super::msg::{Act, CoreFx, Fx, Key, Overlay, Room, Tone};
use super::rooms;
use super::state::DeskState;
use super::text;
use super::tone::mix;
use crate::tui::shell::theme::ThemeId;

pub const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Move",
        &[
            ("tab", "next room"),
            ("alt 1 to 6", "go to a room"),
            ("alt 0, esc", "home"),
            ("ctrl k", "find anything"),
            ("ctrl r", "refresh"),
            ("ctrl ↑ ↓", "switch coworker"),
            ("↑ ↓", "scroll, or move in a list"),
            ("← →", "switch section"),
        ],
    ),
    (
        "Decide",
        &[
            ("ctrl y", "allow the card you can see"),
            ("ctrl n", "deny it"),
            ("/send", "the only way an email leaves"),
            ("ctrl x", "stop the current work"),
            ("esc esc", "stop Dive at once"),
        ],
    ),
    (
        "Write",
        &[
            ("enter", "send"),
            ("ctrl j", "new line"),
            ("@", "bring in a coworker, or add a file"),
            ("/", "commands"),
            ("ctrl w", "delete a word"),
            ("ctrl u", "clear the line"),
            ("ctrl c", "clear, then leave"),
        ],
    ),
    (
        "See",
        &[
            ("F2", "show or hide details"),
            ("ctrl \\", "show or hide the list"),
            ("F3", "select text with the mouse"),
            ("F4", "Dive"),
            ("F6", "type in the Code terminal"),
            ("ctrl g", "vault graph"),
            ("ctrl t", "theme"),
        ],
    ),
];

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub label: String,
    pub kind: String,
    pub who: Option<String>,
    pub action: PaletteAction,
}

#[derive(Debug, Clone)]
pub enum PaletteAction {
    GoRoom(Room),
    GoTab(Room, usize),
    Talk(String),
    OpenThread { thread_id: String, who: String },
    OpenCodeFile(String),
    SelectModel(Option<String>),
    OpenDive,
    VaultGraph,
    CycleTheme,
    Undo,
    CheckAudit,
    Help,
    Quit,
}

pub fn palette_items(s: &DeskState) -> Vec<PaletteItem> {
    if s.overlay == Some(Overlay::Models) {
        let mut out = vec![PaletteItem {
            label: "Auto".to_owned(),
            kind: "picks for you".to_owned(),
            who: None,
            action: PaletteAction::SelectModel(None),
        }];
        for m in &s.data.models {
            if !m.available {
                continue;
            }
            let size = m
                .size_bytes
                .map(|b| format!("{:.1} GB", b as f64 / 1_073_741_824.0))
                .unwrap_or_else(|| "-".to_owned());
            let kind = if m.resident {
                format!("{size}  loaded")
            } else {
                size
            };
            out.push(PaletteItem {
                label: m.id.clone(),
                kind,
                who: None,
                action: PaletteAction::SelectModel(Some(m.id.clone())),
            });
        }
        let q = s.query.trim().to_ascii_lowercase();
        if !q.is_empty() {
            out.retain(|it| {
                let hay = format!("{} {}", it.label, it.kind).to_ascii_lowercase();
                q.split_whitespace().all(|w| hay.contains(w))
            });
        }
        return out;
    }

    let q = s.query.trim().to_ascii_lowercase();
    let mut items = Vec::new();

    if s.search_files_only {
        if s.room == Room::Code {
            if !s.code.files_index.is_empty() {
                for path in &s.code.files_index {
                    items.push(PaletteItem {
                        label: path.clone(),
                        kind: "File".to_owned(),
                        who: None,
                        action: PaletteAction::OpenCodeFile(path.clone()),
                    });
                }
            } else {
                for entry in &s.code.tree {
                    if !entry.is_dir {
                        items.push(PaletteItem {
                            label: entry.path.clone(),
                            kind: "File".to_owned(),
                            who: None,
                            action: PaletteAction::OpenCodeFile(entry.path.clone()),
                        });
                    }
                }
            }
        } else {
            for f in &s.data.files {
                items.push(PaletteItem {
                    label: f.name.clone(),
                    kind: "File".to_owned(),
                    who: None,
                    action: PaletteAction::GoTab(Room::Library, 1),
                });
            }
        }
    } else {
        // 1. Rooms
        for room in Room::TOP {
            items.push(PaletteItem {
                label: room.label().to_owned(),
                kind: "Room".to_owned(),
                who: None,
                action: PaletteAction::GoRoom(room),
            });
        }
        // 2. Coworkers
        for m in &s.data.crew {
            items.push(PaletteItem {
                label: m.name.clone(),
                kind: "Coworker".to_owned(),
                who: Some(m.id.clone()),
                action: PaletteAction::Talk(m.id.clone()),
            });
        }
        // 3. Actions
        if s.data.local && s.data.dive_enabled {
            items.push(PaletteItem {
                label: "Ask Dive to use this computer".to_owned(),
                kind: "Action  F4".to_owned(),
                who: Some("dive".to_owned()),
                action: PaletteAction::OpenDive,
            });
        }
        items.push(PaletteItem {
            label: "Vault graph".to_owned(),
            kind: "Library  ctrl g".to_owned(),
            who: None,
            action: PaletteAction::VaultGraph,
        });
        items.push(PaletteItem {
            label: "Switch theme".to_owned(),
            kind: "Action  ctrl t".to_owned(),
            who: None,
            action: PaletteAction::CycleTheme,
        });
        items.push(PaletteItem {
            label: "Undo the last change".to_owned(),
            kind: "Action".to_owned(),
            who: None,
            action: PaletteAction::Undo,
        });
        items.push(PaletteItem {
            label: "Check the audit chain".to_owned(),
            kind: "Action".to_owned(),
            who: None,
            action: PaletteAction::CheckAudit,
        });
        items.push(PaletteItem {
            label: "Show all keys".to_owned(),
            kind: "Action  ?".to_owned(),
            who: None,
            action: PaletteAction::Help,
        });
        items.push(PaletteItem {
            label: "Leave".to_owned(),
            kind: "Action  ctrl q".to_owned(),
            who: None,
            action: PaletteAction::Quit,
        });
        // 4. Secondary tabs
        for room in Room::TOP {
            for (ti, tab) in room.tabs().iter().enumerate() {
                items.push(PaletteItem {
                    label: (*tab).to_owned(),
                    kind: room.label().to_owned(),
                    who: None,
                    action: PaletteAction::GoTab(room, ti),
                });
            }
        }

        // With a query: add threads, files, runs.
        if !q.is_empty() {
            for th in &s.data.threads {
                if !th.title.is_empty() {
                    let who = if th.who.is_empty() {
                        "lead".to_owned()
                    } else {
                        th.who.clone()
                    };
                    items.push(PaletteItem {
                        label: th.title.clone(),
                        kind: "Thread".to_owned(),
                        who: Some(who.clone()),
                        action: PaletteAction::OpenThread {
                            thread_id: th.thread_id.clone(),
                            who,
                        },
                    });
                }
            }
            for f in &s.data.files {
                if !f.name.is_empty() {
                    items.push(PaletteItem {
                        label: f.name.clone(),
                        kind: "File".to_owned(),
                        who: None,
                        action: PaletteAction::GoTab(Room::Library, 1),
                    });
                }
            }
            for r in &s.data.runs {
                if !r.prompt.is_empty() {
                    items.push(PaletteItem {
                        label: r.prompt.clone(),
                        kind: "Run".to_owned(),
                        who: None,
                        action: PaletteAction::GoRoom(Room::Team),
                    });
                }
            }
        }
    }

    if !q.is_empty() {
        let words: Vec<&str> = q.split_whitespace().collect();
        items.retain(|it| {
            let hay = format!("{} {}", it.label, it.kind).to_ascii_lowercase();
            words.iter().all(|w| hay.contains(w))
        });
        items.sort_by_key(|it| !it.label.to_ascii_lowercase().starts_with(&q));
    }

    items
}

pub fn apply_palette_item(s: &mut DeskState, idx: usize) -> Vec<Fx> {
    let items = palette_items(s);
    let Some(item) = items.get(idx).cloned() else {
        s.overlay = None;
        s.search_files_only = false;
        return Vec::new();
    };
    s.overlay = None;
    s.search_files_only = false;
    match item.action {
        PaletteAction::GoRoom(room) => s.go(room, None, None),
        PaletteAction::GoTab(room, tab) => s.go(room, Some(tab), None),
        PaletteAction::Talk(who) => s.talk(&who),
        PaletteAction::OpenThread { thread_id, who } => {
            s.team.selected_thread.insert(who.clone(), Some(thread_id));
            s.go(Room::Team, None, Some(&who))
        }
        PaletteAction::OpenCodeFile(path) => rooms::code::act(s, rooms::code::Act::OpenFile(path)),
        PaletteAction::SelectModel(model) => {
            s.data.model = model.clone();
            let msg = match model {
                Some(m) => format!("Using {m} for this session."),
                None => "Model selection set to Auto.".to_owned(),
            };
            s.say(msg, Tone::Ok);
            Vec::new()
        }
        PaletteAction::OpenDive => crate::tui::desk::dive::open(s),
        PaletteAction::VaultGraph => {
            let fx = s.go(Room::Library, Some(0), None);
            s.data.vault_graph_open = !s.data.vault_graph_open;
            fx
        }
        PaletteAction::CycleTheme => {
            let next: ThemeId = s.theme.next();
            s.set_theme(next);
            vec![Fx::Core(CoreFx::SaveTheme(next))]
        }
        PaletteAction::Undo => vec![Fx::Core(CoreFx::Undo)],
        PaletteAction::CheckAudit => vec![Fx::Core(CoreFx::CheckAudit)],
        PaletteAction::Help => {
            s.overlay = Some(Overlay::Help);
            s.result = 0;
            Vec::new()
        }
        PaletteAction::Quit => {
            s.quit = true;
            Vec::new()
        }
    }
}

pub fn handle_key(s: &mut DeskState, k: &Key) -> Vec<Fx> {
    match s.overlay {
        None => Vec::new(),
        Some(Overlay::Help) => match k {
            Key::Up => {
                s.result = s.result.saturating_sub(1);
                Vec::new()
            }
            Key::Down => {
                s.result = s.result.saturating_add(1);
                Vec::new()
            }
            Key::PgUp => {
                s.result = s.result.saturating_sub(8);
                Vec::new()
            }
            Key::PgDn => {
                s.result = s.result.saturating_add(8);
                Vec::new()
            }
            Key::Esc | Key::Enter | Key::Char('?') | Key::Char('q') => {
                s.overlay = None;
                Vec::new()
            }
            _ => Vec::new(),
        },
        Some(Overlay::Search | Overlay::Models) => {
            let items = palette_items(s);
            match k {
                Key::Esc => {
                    s.overlay = None;
                    s.search_files_only = false;
                    Vec::new()
                }
                Key::Up => {
                    if !items.is_empty() {
                        s.result = s.result.saturating_sub(1);
                    }
                    Vec::new()
                }
                Key::Down => {
                    if !items.is_empty() {
                        s.result = (s.result + 1).min(items.len() - 1);
                    }
                    Vec::new()
                }
                Key::Enter => {
                    if !items.is_empty() {
                        let pick = s.result.min(items.len() - 1);
                        apply_palette_item(s, pick)
                    } else if s.overlay == Some(Overlay::Search) && !s.query.trim().is_empty() {
                        let prompt = std::mem::take(&mut s.query);
                        s.overlay = None;
                        s.search_files_only = false;
                        rooms::start_message(s, "lead", prompt)
                    } else {
                        s.overlay = None;
                        s.search_files_only = false;
                        Vec::new()
                    }
                }
                Key::Backspace => {
                    s.query.pop();
                    s.result = 0;
                    Vec::new()
                }
                Key::DeleteWord => {
                    while s.query.ends_with(|c: char| c.is_whitespace()) {
                        s.query.pop();
                    }
                    while s.query.ends_with(|c: char| !c.is_whitespace()) {
                        s.query.pop();
                    }
                    s.result = 0;
                    Vec::new()
                }
                Key::Char(ch) if *ch >= ' ' => {
                    s.query.push(*ch);
                    s.result = 0;
                    Vec::new()
                }
                _ => Vec::new(),
            }
        }
    }
}

pub fn draw(c: &mut Canvas<Act>, s: &mut DeskState) {
    let Some(ov) = s.overlay else {
        return;
    };
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    c.dim(0.6);

    match ov {
        Overlay::Search | Overlay::Models => {
            let box_w = 72.min(w - 4).max(20);
            let items = palette_items(s);
            let vis_rows = items.len().min((h - 14).max(3) as usize).min(14);
            let box_h = vis_rows.max(1) as i32 + 5;
            let x = (w - box_w) / 2;
            let y = 2.max((h as f64 * 0.16).floor() as i32);
            if !items.is_empty() {
                s.result = s.result.min(items.len() - 1);
            } else {
                s.result = 0;
            }
            kit::soft_border(
                c,
                x,
                y,
                box_w,
                box_h,
                tones.raised,
                mix(tones.line, tones.accent, 0.3),
            );
            let title_lbl = if ov == Overlay::Models {
                " Switch model "
            } else if s.search_files_only {
                " Find a file "
            } else {
                " Find anything "
            };
            let title_bg = if c.look.color == crate::tui::shell::theme::ColorMode::NoColor
                || c.look.ascii
            {
                None
            } else {
                Some(tones.raised)
            };
            c.put(
                x + 2,
                y,
                title_lbl,
                tones.accent_text,
                Ink {
                    bold: true,
                    bg: title_bg,
                    ..Ink::default()
                },
            );

            let placeholder = if ov == Overlay::Models {
                "Which model should answer?"
            } else if s.search_files_only {
                "Find a file"
            } else {
                "Go to a room, coworker, file or action"
            };
            let shown_q = if s.query.is_empty() {
                placeholder
            } else {
                s.query.as_str()
            };
            let q_fg = if s.query.is_empty() {
                tones.muted
            } else {
                tones.text
            };
            c.put(
                x + 3,
                y + 1,
                &text::cut(shown_q, (box_w - 6).max(1) as usize),
                q_fg,
                Ink::default(),
            );
            if !s.query.is_empty() {
                let cx = x + 3 + (text::len(&s.query) as i32).min(box_w - 6);
                c.put(
                    cx,
                    y + 1,
                    " ",
                    tones.canvas,
                    Ink {
                        bg: Some(tones.accent),
                        ..Ink::default()
                    },
                );
            }
            if items.len() > vis_rows {
                let count_s = format!("{}/{}", s.result + 1, items.len());
                let cw = text::len(&count_s) as i32;
                let cx = x + box_w - 3 - cw;
                let min_x = x + 5 + text::len(shown_q) as i32;
                if cx > min_x {
                    c.put(cx, y + 1, &count_s, tones.muted, Ink::default());
                }
            }
            let (jl, jr, hz) = if c.look.ascii {
                ("+", "+", "-")
            } else {
                ("├", "┤", "─")
            };
            let sep = hz.repeat((box_w - 2).max(0) as usize);
            c.put(x, y + 2, jl, tones.line, Ink::default());
            c.put(x + 1, y + 2, &sep, tones.line, Ink::default());
            c.put(x + box_w - 1, y + 2, jr, tones.line, Ink::default());
            if box_h >= 6 {
                let footer = "↑↓ move   enter open   esc close";
                c.put(
                    x + 3,
                    y + box_h - 2,
                    &text::cut(footer, (box_w - 6).max(1) as usize),
                    tones.muted,
                    Ink::default(),
                );
            }

            if items.is_empty() {
                let empty_msg = if ov == Overlay::Models {
                    "No available models."
                } else {
                    "Nothing matches. Enter asks Ring instead."
                };
                c.put(
                    x + 3,
                    y + 3,
                    &text::cut(empty_msg, (box_w - 6).max(1) as usize),
                    tones.muted,
                    Ink::default(),
                );
            } else {
                let off = s.result.saturating_sub(vis_rows.saturating_sub(1));
                for (i, item) in items.iter().skip(off).take(vis_rows).enumerate() {
                    let real_i = i + off;
                    let on = real_i == s.result;
                    let row_y = y + 3 + i as i32;
                    let row_bg = if on { tones.bubble } else { tones.raised };
                    if on {
                        c.fill(x + 1, row_y, (box_w - 2).max(1), 1, row_bg);
                    }
                    let mut lx = x + 3;
                    if let Some(ref who) = item.who {
                        let looks = s
                            .data
                            .mate(who)
                            .map(|m| m.looks)
                            .unwrap_or_else(|| face::looks_for(who));
                        c.put(
                            lx,
                            row_y,
                            "●",
                            face::name_color(&looks, &tones),
                            Ink {
                                bg: Some(row_bg),
                                ..Ink::default()
                            },
                        );
                        lx += 2;
                    }
                    let label_fg = if on { tones.bubble_ink } else { tones.text };
                    let kind_fg = if on {
                        mix(tones.bubble, tones.bubble_ink, 0.78)
                    } else {
                        tones.muted
                    };
                    let label_max = (box_w - 24).max(8) as usize;
                    c.put(
                        lx,
                        row_y,
                        &text::cut(&item.label, label_max),
                        label_fg,
                        Ink {
                            bold: on,
                            bg: Some(row_bg),
                            ..Ink::default()
                        },
                    );
                    let kw = text::len(&item.kind) as i32;
                    let kx = x + box_w - 3 - kw;
                    if kx > lx + 2 {
                        c.put(
                            kx,
                            row_y,
                            &item.kind,
                            kind_fg,
                            Ink {
                                bg: Some(row_bg),
                                ..Ink::default()
                            },
                        );
                    }
                    c.hit(x, row_y, box_w, 1, Act::PickResult(real_i));
                }
            }
        }
        Overlay::Help => {
            let two = w >= 116;
            let cw = 54i32;
            let box_w = (w - 4).min(if two { cw * 2 + 4 } else { cw + 4 }).max(24);
            let cols: [&[usize]; 2] = if two {
                [&[0, 1], &[2, 3]]
            } else {
                [&[0, 1, 2, 3], &[]]
            };
            let tallest = cols
                .iter()
                .map(|grp| {
                    grp.iter()
                        .map(|&gi| KEYS[gi].1.len() as i32 + 2)
                        .sum::<i32>()
                })
                .max()
                .unwrap_or(8);
            let box_h = (h - 2).min(tallest + 4).max(8);
            let x = (w - box_w) / 2;
            let y = 1.max((h - box_h) / 2);
            let more = (tallest - 1 - (box_h - 4)).max(0) as usize;
            s.result = s.result.min(more);

            kit::soft_border(
                c,
                x,
                y,
                box_w,
                box_h,
                tones.raised,
                mix(tones.line, tones.accent, 0.3),
            );
            c.put(
                x + 2,
                y,
                " Keyboard shortcuts ",
                tones.accent_text,
                Ink {
                    bold: true,
                    bg: if c.look.color == crate::tui::shell::theme::ColorMode::NoColor
                        || c.look.ascii
                    {
                        None
                    } else {
                        Some(tones.raised)
                    },
                    ..Ink::default()
                },
            );
            let tip = if more > 0 {
                "↑ ↓ more   esc close"
            } else {
                "Tab and arrows move you while the message is empty. Once you type, they edit it."
            };
            c.put(
                x + 3,
                y + box_h - 2,
                &text::cut(tip, (box_w - 6).max(1) as usize),
                tones.muted,
                Ink::default(),
            );

            for (ci, grp) in cols.iter().enumerate() {
                if grp.is_empty() {
                    continue;
                }
                let mut row_y = y + 1 - s.result as i32;
                let col_x = x + 3 + ci as i32 * cw;
                for &gi in *grp {
                    let (heading, pairs) = KEYS[gi];
                    if row_y > y && row_y < y + box_h - 2 {
                        c.put(
                            col_x,
                            row_y,
                            heading,
                            tones.accent_text,
                            Ink {
                                bold: true,
                                ..Ink::default()
                            },
                        );
                    }
                    row_y += 1;
                    for (k, desc) in pairs {
                        if row_y > y && row_y < y + box_h - 2 {
                            c.put(col_x, row_y, k, tones.text, Ink::default());
                            let desc_max = (cw.min(box_w) - 17).max(4) as usize;
                            c.put(
                                col_x + 13,
                                row_y,
                                &text::cut(desc, desc_max),
                                tones.muted,
                                Ink::default(),
                            );
                        }
                        row_y += 1;
                    }
                    row_y += 1;
                }
            }
        }
    }
}
