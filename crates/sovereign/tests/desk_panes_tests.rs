//! Layout checks for the split rooms: dividers, empty states and responsive boxes.
//! Run with `DESK_DUMP=1 cargo test --test desk_panes_tests -- --nocapture` to see the screens.

use serde_json::json;
use sovereign::daemon_client::vault::VaultBacklinkRow;
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::canvas::Canvas;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::msg::{self, Room};
use sovereign::tui::desk::rooms::{code, library, routines};
use sovereign::tui::desk::rows::{build_crew, InboxRow, Mate, ModelRow, RoutineRow, RunRow};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use sovereign_types::NetStatus;

fn state(room: Room, tab: usize) -> DeskState {
    let mut s = DeskState::new(
        ThemeId::Dark,
        ColorMode::NoColor,
        false,
        false,
        FaceSet::Smooth,
    );
    s.room = room;
    s.tab[room.idx()] = tab;
    s.data.conn = Conn::Connected;
    s.data.loaded = true;
    s.data.ring_on = true;
    s.data.ok_at = Some(10.0);
    s.now = 10.0;
    s.data.net = Some(NetStatus::Clean);
    s.data.crew = build_crew(
        &[
            Mate::from_json(&json!({ "id": "lead", "name": "Ring Lead" })).unwrap(),
            Mate::from_json(&json!({ "id": "analyst", "name": "Analyst" })).unwrap(),
        ],
        true,
        false,
    );
    s
}

fn rows(c: &Canvas<msg::Act>) -> Vec<String> {
    (0..c.h).map(|y| c.row_text(y)).collect()
}

fn show(name: &str, s: &mut DeskState, w: i32, h: i32) -> Vec<String> {
    let out = rows(&render(s, w, h));
    if std::env::var_os("DESK_DUMP").is_some() {
        println!("=== {name} {w}x{h}");
        for r in &out {
            println!("{}", r.trim_end());
        }
    }
    out
}

fn ch(row: &str, x: i32) -> char {
    row.chars().nth(x as usize).unwrap_or(' ')
}

#[test]
fn empty_routines_message_is_never_cut() {
    for tab in 0..2 {
        for (w, h) in [(152, 42), (100, 30), (60, 18)] {
            let txt = show("routines", &mut state(Room::Routines, tab), w, h).join("\n");
            assert!(
                txt.contains("Nothing runs on a schedule yet"),
                "{w}x{h}:\n{txt}"
            );
            assert!(!txt.contains('…'), "text cut at {w}x{h}:\n{txt}");
            assert!(txt.contains("new routine"), "{w}x{h}:\n{txt}");
        }
    }
}

#[test]
fn empty_library_panes_do_not_repeat_each_other() {
    for tab in 0..4 {
        for (w, h) in [(152, 42), (90, 30), (126, 24)] {
            let out = show("library", &mut state(Room::Library, tab), w, h);
            if tab == 0 {
                let txt = out.join("\n");
                assert_eq!(txt.matches("No notes yet").count(), 1, "{w}x{h}:\n{txt}");
                assert!(txt.contains("No note open"), "{w}x{h}:\n{txt}");
            }
        }
    }
}

#[test]
fn machine_diagram_keeps_clear_of_the_edge_marker() {
    for w in 79..=220 {
        let out = rows(&render(&mut state(Room::System, 0), w, 42));
        let y = out.iter().position(|r| r.contains("0 out")).unwrap();
        let edge = out[y].chars().position(|c| c == '┊').unwrap() as i32;
        for x in (edge - 2)..edge {
            assert_eq!(ch(&out[y], x), ' ', "box touches the edge at width {w}");
        }
        assert!(
            out[y + 1].contains("internet"),
            "marker clipped at width {w}"
        );
        for name in ["terminal", "loopback", "GPU", "isolated"] {
            assert!(out[y + 1].contains(name), "{name} clipped at width {w}");
        }
    }
}

fn inbox_state() -> DeskState {
    let mut s = state(Room::Inbox, 0);
    s.data.raw_inbox = vec![InboxRow::from_json(&json!({
        "item_id": "in-1", "tab": "needs_you", "title": "Which baseline should I use?",
        "summary": "Two signed baselines differ.", "created_at": "2026-12-27T09:55:00Z"
    }))
    .unwrap()];
    s.data.runs = vec![RunRow::from_json(&json!({
        "run_id": "r-1", "thread_id": "t-1", "prompt": "@analyst Check Q3 variance",
        "status": "completed", "summary": "Variance is 4.2% under plan.",
        "created_at": "2026-12-27T09:50:00Z", "finished_at": "2026-12-27T09:52:00Z"
    }))
    .unwrap()];
    s.data.rebuild_asks();
    s
}

#[test]
fn inbox_card_and_composer_share_both_edges() {
    for (w, h) in [(152, 42), (100, 32), (240, 60)] {
        let out = show("inbox", &mut inbox_state(), w, h);
        let lw = 50.min((w as f64 * 0.36).floor() as i32);
        let dw = (w - lw - 8).min(100);
        for (y, row) in out.iter().enumerate().take(h as usize - 1).skip(2) {
            assert!(
                matches!(ch(row, lw), '│' | '┼'),
                "divider broken on row {y}"
            );
        }
        for glyph in ['┌', '└'] {
            let at = |r: &&String| ch(r, lw + 4) == glyph;
            assert_eq!(out.iter().filter(at).count(), 2, "{w}x{h} {glyph}");
            for r in out.iter().filter(at) {
                assert!(matches!(ch(r, lw + 3 + dw), '┐' | '┘'), "{w}x{h}: {r}");
            }
        }
    }
    show("inbox", &mut inbox_state(), 90, 24);
    let mut done = inbox_state();
    done.inbox.selected_id = Some("r-1".to_owned());
    let txt = show("inbox finished", &mut done, 152, 34).join("\n");
    assert_eq!(
        txt.matches("@analyst Check Q3 variance").count(),
        2,
        "title belongs in the list and once in the card:\n{txt}"
    );
    for tab in 1..3 {
        show("inbox", &mut state(Room::Inbox, tab), 152, 34);
    }
}

#[test]
fn code_columns_have_unbroken_dividers() {
    let mut s = state(Room::Code, 0);
    s.code.git_branch = Some("main".to_owned());
    s.code.repo_root = "C:/work/atlas".to_owned();
    s.code.tree = [("src", true), ("Cargo.toml", false)]
        .map(|(n, d)| code::FileEntry {
            path: n.to_owned(),
            name: n.to_owned(),
            is_dir: d,
            depth: 0,
            expanded: false,
            mark: None,
        })
        .to_vec();
    let out = show("code", &mut s, 152, 42);
    for (y, row) in out.iter().enumerate().take(41).skip(2) {
        for x in [26, 98] {
            assert!(
                matches!(ch(row, x), '│' | '┼' | '├' | '┤'),
                "divider broken at {x},{y}: {row}"
            );
        }
    }
    show("code", &mut s, 110, 30);
    s.code.pty.open_overlay = true;
    show("code terminal", &mut s, 130, 30);
}

#[test]
fn populated_rooms_render() {
    let mut s = state(Room::Routines, 0);
    s.routines.loaded = true;
    s.routines.routines = [
        ("rt-1", "lead", "Morning folder check", "daily 03:30"),
        ("rt-2", "analyst", "Weekly variance", "mondays 08:30"),
    ]
    .iter()
    .filter_map(|(id, bot, title, sched)| {
        RoutineRow::from_json(&json!({
            "id": id, "bot_id": bot, "title_sentence": title, "schedule": sched,
            "enabled": true, "next_run_at": "2026-12-28T08:30:00Z"
        }))
    })
    .collect();
    s.routines.runs = vec![routines::RoutineRunRow {
        status: "completed".to_owned(),
        at: "2026-12-27T09:00:00Z".to_owned(),
        summary: "Two new files".to_owned(),
    }];
    show("routines", &mut s, 152, 42);
    s.tab[Room::Routines.idx()] = 1;
    let table = show("routines", &mut s, 152, 42);
    let head = table.iter().find(|r| r.contains("Status")).unwrap();
    let col = |r: &str, needle: &str| r.find(needle).map(|b| r[..b].chars().count());
    let row = table
        .iter()
        .find(|r| r.contains("Weekly variance"))
        .unwrap();
    assert_eq!(col(head, "Routine"), Some(11));
    assert_eq!(col(row, "Weekly variance"), Some(11));
    show("routines", &mut s, 80, 24);

    let mut s = state(Room::Library, 0);
    s.library.vault_loaded = true;
    s.library.vault_groups = vec![library::VaultGroup {
        header: "Company".to_owned(),
        scope: "_company".to_owned(),
        items: (1..4)
            .map(|i| library::VaultItem {
                path: format!("n{i}.md"),
                scope: "_company".to_owned(),
                title: format!("Note {i}"),
                date: Some("2026-12-27".to_owned()),
                anomaly_count: 0,
                tags: vec!["ops".to_owned()],
                snippet: None,
            })
            .collect(),
    }];
    show("library", &mut s, 152, 30);
    s.library.vault_note = serde_json::from_value(json!({
        "path": "n1.md", "scope": "_company", "title": "Note 1",
        "content_md": "# Note 1\n\nThe folder check found two new files.\n\n- budget.xlsx\n- plan.pdf",
        "links": ["Note 2"], "tags": ["ops", "daily"]
    }))
    .ok();
    assert!(s.library.vault_note.is_some());
    s.library.vault_backlinks = vec![VaultBacklinkRow {
        source_path: "n3.md".to_owned(),
        title: "Note 3".to_owned(),
        snippet: String::new(),
    }];
    show("library note", &mut s, 152, 34);

    let mut s = state(Room::System, 0);
    s.data.status.vram_used_mb = Some(5836);
    s.data.status.vram_total_mb = Some(8192);
    s.data.models = vec![ModelRow {
        id: "qwen2.5-7b".to_owned(),
        resident: true,
        size_bytes: Some(4_700_000_000),
        available: true,
        missing_reason: None,
    }];
    for tab in 0..4 {
        s.tab[Room::System.idx()] = tab;
        show("system", &mut s, 152, 42);
    }
    s.tab[Room::System.idx()] = 0;
    show("system", &mut s, 80, 24);
}

#[test]
fn c4_05_vram_bar_uses_bubble_color_for_aa_contrast() {
    let mut s = state(Room::System, 0);
    s.look.color = ColorMode::TrueColor;
    s.look.ascii = false;
    s.data.status.vram_used_mb = Some(6000);
    s.data.status.vram_total_mb = Some(8192);
    s.data.status.model_resident = Some("qwen2.5-7b".to_owned());
    let c = render(&mut s, 120, 36);
    let mut found_bubble_bg = false;
    for y in 0..c.h {
        for x in 0..c.w {
            if let Some(cell) = c.cell(x, y) {
                if cell.ch == 'q' && cell.bg == s.tones.bubble {
                    found_bubble_bg = true;
                    break;
                }
            }
        }
        if found_bubble_bg {
            break;
        }
    }
    assert!(found_bubble_bg, "VRAM bar label should use tones.bubble bg");
}

#[test]
fn c4_09_overview_shows_audit_chain_at_94x29_and_gaps_large_seq() {
    let mut s = state(Room::System, 0);
    s.system.now_unix = 1_798_354_800;
    s.system.offset_secs = 0;
    s.system.audit_report = Some(sovereign_safety::AuditVerifyReport {
        ok: true,
        status: sovereign_safety::AuditVerifyStatus::Verified,
        checked_events: 123456,
        error: None,
    });
    s.system.audit_events = vec![sovereign_types::AuditEvent {
        seq: 123456,
        ts: "2026-12-27T09:00:00Z".to_owned(),
        event: json!({ "kind": "ring_run_completed" }),
        prev_hash: "00000000".to_owned(),
        hash: "deadbeef1234".to_owned(),
    }];
    let narrow = rows(&render(&mut s, 94, 29)).join("\n");
    assert!(narrow.contains("Audit chain"), "Audit chain missing at 94x29:\n{narrow}");

    let wide = rows(&render(&mut s, 120, 36));
    let line = wide
        .iter()
        .find(|r| r.contains("deadbeef") && r.contains("123456"))
        .expect("audit event row should contain hash8 and seq");
    let h_pos = line.find("deadbeef").unwrap();
    let s_pos = line.find("123456").unwrap();
    assert!(
        s_pos >= h_pos + 8 + 2,
        "expected >= 2 col gap between hash8 and seq: {line}"
    );
}
