//! Debug-only screenshot renderer (`sovereign tui --shot <room> <W>x<H>`).
//!
//! Renders deterministic fake data directly through the real `app::render` pipeline
//! (or a gallery of all 8 VISI heads when `room == "faces"`) with zero network calls.

use super::app::render;
use super::canvas::{Canvas, Ink, Look, Rgb};
use super::face::{looks_for, FaceSet, Faces, Pose, Shape};
use super::msg::Room;
use super::rows::{build_crew, InboxRow, Mate, RoutineRow, RunRow, ThreadRow};
use super::state::{Conn, DeskState};
use super::tone::for_theme;
use crate::tui::shell::theme::{ColorMode, ThemeId};
use serde_json::json;
use sovereign_types::NetStatus;
use std::fmt::Write as _;

pub fn parse_size(raw: &str) -> Option<(i32, i32)> {
    let (ws, hs) = raw.trim().split_once('x')?;
    let w: i32 = ws.parse().ok()?;
    let h: i32 = hs.parse().ok()?;
    if !(10..=400).contains(&w) || !(5..=200).contains(&h) {
        return None;
    }
    Some((w, h))
}

fn demo_state(theme: ThemeId, color: ColorMode, ascii: bool, room: Room) -> DeskState {
    let mut s = DeskState::new(theme, color, ascii, false, FaceSet::Smooth);
    s.room = room;
    s.now = 10.0;
    s.life.woke = 9.0;
    s.data.conn = Conn::Connected;
    s.data.loaded = true;
    s.data.ok_at = Some(10.0);
    s.data.ring_on = true;
    s.data.local = true;
    s.data.dive_enabled = true;
    s.data.net = Some(NetStatus::Clean);
    s.data.status.audit_ok = true;
    s.data.status.vram_used_mb = Some(5836);
    s.data.status.vram_total_mb = Some(8192);
    s.data.status.model_resident = Some("qwen2.5-7b".to_owned());

    let bots: Vec<Mate> = [
        json!({ "id": "lead", "name": "Ring Lead", "description": "Plans and hands out work.", "role_template": "lead" }),
        json!({ "id": "analyst", "name": "Analyst", "description": "Compares numbers and finds what moved.", "role_template": "analyst" }),
        json!({ "id": "doc-writer", "name": "Doc Writer", "description": "Drafts memos, briefs and mail.", "role_template": "writer" }),
        json!({ "id": "librarian", "name": "Librarian", "description": "Finds the document and cites it.", "role_template": "librarian" }),
        json!({ "id": "monitor", "name": "Monitor", "description": "Watches folders, sources and scans.", "role_template": "monitor" }),
        json!({ "id": "engineer", "name": "Engineer", "description": "Checks code and runs tests.", "role_template": "engineer" }),
    ]
    .iter()
    .filter_map(Mate::from_json)
    .collect();
    s.data.crew = build_crew(&bots, true, true);
    s.who = "lead".to_owned();

    s.data.threads = [
        json!({ "thread_id": "t-1", "title": "@analyst Quarterly budget variance", "updated_at": "2026-12-27T10:00:00Z", "run_count": 2 }),
        json!({ "thread_id": "t-2", "title": "@lead Morning triage", "updated_at": "2026-12-27T09:30:00Z", "run_count": 1 }),
    ]
    .iter()
    .filter_map(ThreadRow::from_json)
    .collect();

    s.data.runs = [
        json!({ "run_id": "r-1", "thread_id": "t-1", "prompt": "@analyst Check Q3 variance", "status": "completed", "summary": "Variance is 4.2% under plan.", "created_at": "2026-12-27T09:50:00Z", "finished_at": "2026-12-27T09:52:00Z" }),
        json!({ "run_id": "r-2", "thread_id": "t-2", "prompt": "@monitor Morning folder check", "status": "running", "stage": "Scanning folder", "created_at": "2026-12-27T10:01:00Z" }),
    ]
    .iter()
    .filter_map(RunRow::from_json)
    .collect();

    s.data.routines = [
        json!({ "id": "rt-1", "bot_id": "monitor", "title_sentence": "Folder check", "schedule": "daily 08:30", "enabled": true, "next_run_at": "2026-12-28T08:30:00Z" }),
        json!({ "id": "rt-2", "bot_id": "analyst", "title_sentence": "Weekly variance", "schedule": "daily 14:00", "enabled": true, "next_run_at": "2026-12-27T14:00:00Z" }),
    ]
    .iter()
    .filter_map(RoutineRow::from_json)
    .collect();

    s.data.raw_inbox = [
        json!({ "item_id": "in-1", "tab": "needs_you", "title": "Confirm draft for Priya Nair", "summary": "Weekly summary email is ready.", "created_at": "2026-12-27T09:55:00Z" }),
    ]
    .iter()
    .filter_map(InboxRow::from_json)
    .collect();

    s.data.rebuild_asks();
    s
}

/// Render all 8 VISI head shapes side-by-side so the owner can inspect silhouettes and eyes.
pub fn render_visi_gallery(
    w: i32,
    h: i32,
    theme: ThemeId,
    color: ColorMode,
    ascii: bool,
) -> String {
    let tones = for_theme(theme);
    let look = Look { color, ascii };
    let mut c = Canvas::<()>::new(w, h, tones.canvas, tones, look);
    let mut faces = Faces::new(FaceSet::Smooth);

    let title =
        "MAOS Sovereign — VISI bot heads (from web-gui/src/vendor/visi/core/parts/heads.ts)";
    c.put(
        2,
        1,
        title,
        tones.text,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );

    let entries: [(Shape, &str, &str); 8] = [
        (Shape::Big, "Ring", "lead"),
        (Shape::Dome, "Analyst", "analyst"),
        (Shape::Pebble, "Writer", "writer"),
        (Shape::Drop, "Librarian", "librarian"),
        (Shape::Block, "Monitor", "monitor"),
        (Shape::Loaf, "Engineer", "engineer"),
        (Shape::Small, "Dive", "dive"),
        (Shape::Capsule, "Capsule", "capsule-demo"),
    ];

    let cell_w = (w - 4) / 4;
    for (idx, (shape, label, bot_id)) in entries.iter().enumerate() {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        let x0 = 2 + col * cell_w + (cell_w - 14).max(0) / 2;
        let y0 = 4 + row * 12;
        let mut looks = looks_for(bot_id);
        looks.shape = *shape;
        faces.draw(
            &mut c,
            x0,
            y0,
            14,
            7,
            label,
            looks,
            0.0,
            Pose {
                look: Some((0.0, 0.0)),
                mood: None,
                up: 0.0,
                fade: 0.0,
                still: true,
            },
        );
        let caption = format!("{label} ({shape:?})");
        let cx = x0 + (14 - caption.chars().count() as i32) / 2;
        c.put(
            cx.max(0),
            y0 + 8,
            &caption,
            looks.base,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
    }

    canvas_to_string(&c, color != ColorMode::NoColor && !ascii)
}

pub fn render_shot(
    room_name: &str,
    w: i32,
    h: i32,
    theme: ThemeId,
    color: ColorMode,
    ascii: bool,
) -> Result<String, String> {
    let key = room_name.trim().to_ascii_lowercase();
    if key == "faces" {
        return Ok(render_visi_gallery(w, h, theme, color, ascii));
    }
    let room = match key.as_str() {
        "home" => Room::Home,
        "team" => Room::Team,
        "code" => Room::Code,
        "inbox" => Room::Inbox,
        "routines" => Room::Routines,
        "library" => Room::Library,
        "system" => Room::System,
        other => {
            return Err(format!(
                "unknown shot room '{other}' (expected: home, team, code, inbox, routines, library, system, faces)"
            ));
        }
    };
    let mut s = demo_state(theme, color, ascii, room);
    let c = render(&mut s, w, h);
    Ok(canvas_to_string(&c, color != ColorMode::NoColor && !ascii))
}

fn canvas_to_string<A: Clone>(c: &Canvas<A>, ansi: bool) -> String {
    let mut out = String::new();
    let mut last_fg: Option<Rgb> = None;
    let mut last_bg: Option<Rgb> = None;
    for y in 0..c.h {
        if y > 0 {
            out.push('\n');
        }
        for x in 0..c.w {
            let Some(cell) = c.cell(x, y) else { continue };
            if ansi && (last_fg != Some(cell.fg) || last_bg != Some(cell.bg)) {
                let _ = write!(
                    out,
                    "\x1b[38;2;{};{};{};48;2;{};{};{}m",
                    cell.fg.0, cell.fg.1, cell.fg.2, cell.bg.0, cell.bg.1, cell.bg.2
                );
                last_fg = Some(cell.fg);
                last_bg = Some(cell.bg);
            }
            out.push(cell.ch);
            if let Some(ref extra) = cell.extra {
                out.push_str(extra);
            }
        }
        if ansi {
            out.push_str("\x1b[0m");
            last_fg = None;
            last_bg = None;
        }
    }
    out.push('\n');
    out
}
