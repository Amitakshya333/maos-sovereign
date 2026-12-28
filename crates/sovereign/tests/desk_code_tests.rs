//! Tests for Order 06: Code room and embedded `vt100` terminal area.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::json;
use sovereign::daemon_client::code::{
    CodeConfigInfo, CodeFileReadResult, CodeSessionInfo, CodeStreamEvent,
};
use sovereign::daemon_client::DaemonClient;
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::canvas::Canvas;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::msg::{self, Key, Overlay, Room};
use sovereign::tui::desk::net::Ctx;
use sovereign::tui::desk::overlays::{self, apply_palette_item, palette_items, PaletteAction};
use sovereign::tui::desk::rooms::code::{
    self, build_editor_command, group_conv_items, parse_diff_preview, pty_layout, CardKind,
    ConvItem, DiffLineKind, FileEntry, GroupedItem, OpenFile, PendingApproval, StepItem,
};
use sovereign::tui::desk::rows::{FileRow, ThreadRow};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use std::path::{Path, PathBuf};

fn canvas_text(c: &Canvas<msg::Act>) -> String {
    (0..c.h)
        .map(|y| c.row_text(y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn new_code_state(theme: ThemeId, color: ColorMode, ascii: bool) -> DeskState {
    let mut s = DeskState::new(theme, color, ascii, true, FaceSet::Smooth);
    s.room = Room::Code;
    s.data.conn = Conn::Connected;
    s.code.config_loaded = true;
    s.code.enabled = Some(true);
    s.code.session_id = Some("cs-test".to_owned());
    s.code.repo_root = "/repo/demo".to_owned();
    s.code.git_branch = Some("main".to_owned());
    s
}

#[test]
fn diff_preview_is_parsed() {
    // 1. Standard change including lines starting with `-` and `+` themselves.
    let change = "\
--- src/lib.rs
+++ src/lib.rs (lines 10..12)
- - old bullet
- keep_old
+ + new bullet
+ return 1;
";
    let d = parse_diff_preview(change);
    assert_eq!(d.path, "src/lib.rs");
    assert!(!d.is_new_file);
    assert_eq!(d.start_line, Some(10));
    assert_eq!(d.end_line, Some(12));
    assert_eq!(d.removed, 2);
    assert_eq!(d.added, 2);
    assert!(!d.truncated);
    assert_eq!(d.lines[0].kind, DiffLineKind::Old);
    assert_eq!(d.lines[0].text, "- old bullet");
    assert_eq!(d.lines[0].old_line, Some(10));
    assert_eq!(d.lines[2].kind, DiffLineKind::New);
    assert_eq!(d.lines[2].text, "+ new bullet");
    assert_eq!(d.lines[2].new_line, Some(10));

    // 2. New file.
    let new_file = "+++ src/new_mod.rs (new file)\n+ pub fn hi() {}\n";
    let dn = parse_diff_preview(new_file);
    assert_eq!(dn.path, "src/new_mod.rs");
    assert!(dn.is_new_file);
    assert_eq!(dn.added, 1);
    assert_eq!(dn.removed, 0);
    assert!(!dn.truncated);

    // 3. Truncated.
    let trunc = "--- src/big.rs\n+++ src/big.rs (lines 1..5)\n- a\n+ b...[truncated]";
    let dt = parse_diff_preview(trunc);
    assert!(dt.truncated);
    assert_eq!(dt.removed, 1);
    assert_eq!(dt.added, 1);
}

#[test]
fn edit_card_needs_the_diff_on_screen() {
    let diff =
        parse_diff_preview("--- src/lib.rs\n+++ src/lib.rs (lines 30..31)\n- old_val\n+ new_val\n");
    let mut lines = Vec::new();
    for i in 1..=60 {
        lines.push(format!("fn f{i}() {{}}"));
    }
    let file = OpenFile::from_read(CodeFileReadResult {
        path: "src/lib.rs".to_owned(),
        content: lines.join("\n"),
        sha256: "abc".to_owned(),
        size: 600,
    });

    // At 152x42: editor is visible. When editor_scroll hides line 30, shown_card must be None.
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.open_tabs.push(file.clone());
    s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-edit-1".to_owned(),
        kind: CardKind::Edit,
        path: Some("src/lib.rs".to_owned()),
        command: None,
        diff: Some(diff.clone()),
        resolved: None,
    });

    s.code.editor_scroll = 0; // diff starts at row index 29, off-screen when height ~27
    let _ = render(&mut s, 152, 42);
    assert_eq!(
        s.shown_card, None,
        "152x42: diff scrolled off editor must keep shown_card None"
    );

    s.code.editor_scroll = 28; // line 30 is visible!
    let _ = render(&mut s, 152, 42);
    assert_eq!(
        s.shown_card.as_deref(),
        Some("ap-edit-1"),
        "152x42: visible diff + visible buttons must set shown_card"
    );

    // At 80x24: editor is hidden; diff is drawn inline inside conversation.
    let mut narrow = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    narrow.code.open_tabs.push(file);
    narrow.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-edit-narrow".to_owned(),
        kind: CardKind::Edit,
        path: Some("src/lib.rs".to_owned()),
        command: None,
        diff: Some(diff),
        resolved: None,
    });
    let c = render(&mut narrow, 80, 24);
    assert_eq!(
        narrow.shown_card.as_deref(),
        Some("ap-edit-narrow"),
        "80x24: inline diff + buttons visible must set shown_card:\n{}",
        canvas_text(&c)
    );

    // Scrolling the inline diff past the first diff line must clear shown_card.
    narrow.code.diff_scroll = 5;
    let _ = render(&mut narrow, 80, 24);
    assert_eq!(
        narrow.shown_card, None,
        "80x24: scrolled-away inline diff must clear shown_card"
    );

    // Command card scrolled away in conversation must keep shown_card None.
    let mut cmd_s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    for i in 0..30 {
        cmd_s.code.conv.push(ConvItem::User(format!("msg {i}")));
    }
    cmd_s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-cmd-1".to_owned(),
        kind: CardKind::Command,
        path: None,
        command: Some("cargo test --locked".to_owned()),
        diff: None,
        resolved: None,
    });
    cmd_s.code.conv_scroll = 25;
    let _ = render(&mut cmd_s, 152, 42);
    assert_eq!(cmd_s.shown_card, None);
    cmd_s.code.conv_scroll = 0;
    let _ = render(&mut cmd_s, 152, 42);
    assert_eq!(cmd_s.shown_card.as_deref(), Some("ap-cmd-1"));
}

#[test]
fn card_words_ask_before_the_change() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-1".to_owned(),
        kind: CardKind::Edit,
        path: Some("src/main.rs".to_owned()),
        command: None,
        diff: Some(parse_diff_preview(
            "--- src/main.rs\n+++ src/main.rs (lines 1..1)\n- a\n+ b\n",
        )),
        resolved: None,
    });
    let txt = canvas_text(&render(&mut s, 152, 42));
    assert!(txt.contains("Make this change?"), "got:\n{txt}");
    assert!(txt.contains("Apply"), "got:\n{txt}");
    assert!(txt.contains("Skip"), "got:\n{txt}");
    assert!(!txt.contains("Keep"), "must not say Keep:\n{txt}");
    assert!(!txt.contains("Undo"), "must not say Undo:\n{txt}");

    s.code.waiting_approvals.clear();
    s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-2".to_owned(),
        kind: CardKind::Command,
        path: None,
        command: Some("cargo check".to_owned()),
        diff: None,
        resolved: None,
    });
    let cmd_txt = canvas_text(&render(&mut s, 152, 42));
    assert!(cmd_txt.contains("Run this command?"), "got:\n{cmd_txt}");
    assert!(cmd_txt.contains("cargo check"), "got:\n{cmd_txt}");
    assert!(cmd_txt.contains("Run"), "got:\n{cmd_txt}");
    assert!(cmd_txt.contains("Skip"), "got:\n{cmd_txt}");
}

#[test]
fn two_waiting_edits_are_asked_one_at_a_time() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    for (id, file) in [("ap-first", "a.rs"), ("ap-second", "b.rs")] {
        code::apply(
            &mut s,
            code::Msg::StreamEvent(CodeStreamEvent {
                seq: None,
                event: "code.approval.required".to_owned(),
                data: json!({
                    "approval_id": id,
                    "tool": "code.edit",
                    "preview": {
                        "path": file,
                        "diff_preview": format!("--- {file}\n+++ {file} (lines 1..1)\n- 1\n+ 2\n")
                    }
                }),
            }),
        );
    }
    assert_eq!(code::ask(&s).as_deref(), Some("ap-first"));
    let txt1 = canvas_text(&render(&mut s, 152, 42));
    assert!(txt1.contains("1 of 2"), "got:\n{txt1}");
    assert!(txt1.contains("a.rs"));

    code::apply(
        &mut s,
        code::Msg::StreamEvent(CodeStreamEvent {
            seq: None,
            event: "code.approval.resolved".to_owned(),
            data: json!({ "approval_id": "ap-first", "outcome": "allowed" }),
        }),
    );
    assert_eq!(code::ask(&s).as_deref(), Some("ap-second"));
    let txt2 = canvas_text(&render(&mut s, 152, 42));
    assert!(!txt2.contains("1 of 2"));
    assert!(txt2.contains("b.rs"));
}

#[test]
fn turn_active_keeps_the_text() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    code::apply(
        &mut s,
        code::Msg::TurnActiveRejected("please fix parser".to_owned()),
    );
    assert_eq!(s.text, "please fix parser");
    assert!(s
        .toast
        .as_ref()
        .is_some_and(|t| t.text == "Wait for this to finish, or stop it with ctrl x."));
}

#[test]
fn reads_are_grouped() {
    let mk_read = |id: &str| {
        ConvItem::Step(StepItem {
            call_id: id.to_owned(),
            tool: "code_read".to_owned(),
            label: format!("Read {id}.rs"),
            ok: Some(true),
            right: String::new(),
        })
    };
    let items = vec![
        mk_read("a"),
        mk_read("b"),
        mk_read("c"),
        ConvItem::Status("sep".to_owned()),
        mk_read("d"),
        mk_read("e"),
    ];
    let grouped = group_conv_items(&items);
    assert_eq!(grouped.len(), 4);
    assert_eq!(
        grouped[0],
        GroupedItem::ReadGroup {
            count: 3,
            ok: Some(true)
        }
    );
    assert!(matches!(
        grouped[1],
        GroupedItem::Single(ConvItem::Status(_))
    ));
    assert!(matches!(grouped[2], GroupedItem::Single(ConvItem::Step(_))));
    assert!(matches!(grouped[3], GroupedItem::Single(ConvItem::Step(_))));
}

#[test]
fn events_after_reconnect_are_not_repeated() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    let ev = CodeStreamEvent {
        seq: Some(7),
        event: "code.message.delta".to_owned(),
        data: json!({ "text": "hello" }),
    };
    code::apply(&mut s, code::Msg::StreamEvent(ev.clone()));
    code::apply(&mut s, code::Msg::StreamEvent(ev));
    assert_eq!(s.code.stream_delta_buf, "hello");
    assert_eq!(s.code.stream_seq, 7);
}

#[test]
fn terminal_keys_go_to_the_program() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.pty.reset_for_new_session("pty-1".to_owned(), 10, 80);
    s.code.pty.focused = true;
    s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-wait".to_owned(),
        kind: CardKind::Command,
        path: None,
        command: Some("echo hi".to_owned()),
        diff: None,
        resolved: None,
    });

    let fx = code::key(&mut s, &Key::Ctrl('y')).expect("pty must consume ctrl y");
    assert_eq!(fx.len(), 1);
    match &fx[0] {
        msg::Fx::Code(code::Fx::PtyInput { pty_id, data, .. }) => {
            assert_eq!(pty_id, "pty-1");
            assert_eq!(data.as_bytes(), &[0x19]);
        }
        other => panic!("expected PtyInput(0x19), got {other:?}"),
    }
    assert_eq!(
        s.code.waiting_approvals.len(),
        1,
        "must not decide approval"
    );
}

#[test]
fn terminal_output_cannot_escape() {
    let mut pty = code::pty::PtyState::new(10, 40);
    pty.reset_for_new_session("pty-1".to_owned(), 10, 40);
    pty.feed("hi\x1b]52;c;ZXZpbA==\x07\x1b]0;spoof-title\x07\x1b[?1049lok\r\n");

    let tones = sovereign::tui::desk::tone::for_theme(ThemeId::Dark);
    let mut c = Canvas::<()>::new(
        40,
        12,
        tones.side,
        tones,
        sovereign::tui::desk::canvas::Look {
            color: ColorMode::TrueColor,
            ascii: false,
        },
    );
    pty.draw(&mut c, 0, 0, 40, 12);

    for y in 0..12 {
        let row = c.row_text(y);
        assert!(!row.contains('\x1b'), "ESC leaked at row {y}: {row:?}");
        assert!(!row.contains('\x07'), "BEL leaked at row {y}: {row:?}");
        assert!(
            !row.contains("spoof-title"),
            "title leaked at row {y}: {row:?}"
        );
        assert!(!row.contains("ZXZpbA"), "OSC 52 leaked at row {y}: {row:?}");
        for ch in row.chars() {
            assert!(!ch.is_control(), "control char {ch:?} leaked at row {y}");
        }
    }
}

#[test]
fn paste_into_terminal_cannot_end_the_bracket() {
    let evil = "echo hi\x1b[201~; rm -rf /\x1b[\x1b[201~201~";
    let wrapped = code::pty::encode_paste(evil, true);
    assert!(wrapped.starts_with("\x1b[200~"));
    assert!(wrapped.ends_with("\x1b[201~"));
    let inner = &wrapped["\x1b[200~".len()..wrapped.len() - "\x1b[201~".len()];
    assert!(
        !inner.contains("\x1b[201~"),
        "inner leaked end marker: {inner:?}"
    );

    let unwrapped = code::pty::encode_paste(evil, false);
    assert!(!unwrapped.contains("\x1b[200~"));
    assert!(!unwrapped.contains("\x1b[201~"));
}

#[test]
fn editor_is_started_without_a_shell() {
    let tricky = Path::new("/tmp/my folder; echo hi & whoami/file.rs");
    let cmd = build_editor_command("\"my editor\" --wait", tricky, 12).expect("command");
    assert_eq!(cmd.get_program().to_string_lossy(), "my editor");
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(args, vec!["--wait", tricky.to_string_lossy().as_ref()]);
}

#[test]
fn code_size_and_mode_grid() {
    let sizes = [
        (60, 18),
        (80, 24),
        (100, 30),
        (120, 36),
        (152, 42),
        (220, 60),
    ];
    let themes = [ThemeId::Dark, ThemeId::Light, ThemeId::HighContrast];
    let looks = [
        (ColorMode::TrueColor, false),
        (ColorMode::Color256, false),
        (ColorMode::Color16, false),
        (ColorMode::NoColor, false),
        (ColorMode::TrueColor, true),
    ];
    let conns = [
        Conn::Loading,
        Conn::Connected,
        Conn::Reconnecting,
        Conn::Down("offline".to_owned()),
    ];

    for &(w, h) in &sizes {
        for &theme in &themes {
            for &(color, ascii) in &looks {
                for conn in &conns {
                    let mut s = new_code_state(theme, color, ascii);
                    s.data.conn = conn.clone();
                    let canvas = render(&mut s, w, h);
                    let area = Rect::new(0, 0, w as u16, h as u16);
                    let mut buf = Buffer::empty(area);
                    canvas.flush(&mut buf, area);
                }
            }
        }
    }

    // Disabled state displays plain sentence.
    let mut off = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    off.code.enabled = Some(false);
    let txt = canvas_text(&render(&mut off, 120, 36));
    assert!(txt.contains("Code is turned off in sovereign.toml."));
}

#[test]
fn c3_01_mismatched_tab_shows_standalone_diff_without_arming_card() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code
        .open_tabs
        .push(OpenFile::from_read(CodeFileReadResult {
            path: "README.md".to_owned(),
            content: "readme line 1\nreadme line 2\nreadme line 3\nreadme line 4".to_owned(),
            sha256: "r1".to_owned(),
            size: 56,
        }));
    s.code
        .open_tabs
        .push(OpenFile::from_read(CodeFileReadResult {
            path: "src/lib.rs".to_owned(),
            content: "pub fn a() {}\npub fn b() {}\npub fn c() {}\npub fn d() {}".to_owned(),
            sha256: "l1".to_owned(),
            size: 56,
        }));
    s.code.active_tab = 0; // README.md open, NOT src/lib.rs
    s.code.waiting_approvals.push(PendingApproval {
        approval_id: "ap-mismatch".to_owned(),
        kind: CardKind::Edit,
        path: Some("./src\\lib.rs".to_owned()),
        command: None,
        diff: Some(parse_diff_preview(
            "--- src/lib.rs\n+++ src/lib.rs (lines 2..2)\n- pub fn b() {}\n+ pub fn beta() {}\n",
        )),
        resolved: None,
    });

    let txt = canvas_text(&render(&mut s, 152, 42));
    assert!(
        txt.contains("Changes for src/lib.rs"),
        "expected target path banner:\n{txt}"
    );
    assert!(
        !txt.contains("readme line 1"),
        "unrelated README lines must not splice into diff:\n{txt}"
    );
    assert_eq!(s.shown_card, None, "mismatch tab must not arm shown_card");

    // Switching to the normalized matching tab arms shown_card and merges context lines.
    s.code.active_tab = 1;
    let txt_match = canvas_text(&render(&mut s, 152, 42));
    assert!(txt_match.contains("pub fn a() {}"), "got:\n{txt_match}");
    assert_eq!(s.shown_card.as_deref(), Some("ap-mismatch"));
}

#[test]
fn c3_02_c3_03_pty_uses_fitted_dims_and_resizes_and_closes() {
    // 152x42 inline with details: ew = 152 - 27 - 54 = 71 -> cols = 68 (w - 3), rows = 8 (10 - 2)
    let (inline_152, overlay_152, _, ew_152, term_h_152, cols_152, rows_152) =
        pty_layout(152, 42, true, false);
    assert!(inline_152);
    assert!(!overlay_152);
    assert_eq!(ew_152, 71);
    assert_eq!(term_h_152, 10);
    assert_eq!((cols_152, rows_152), (68, 8));

    // 94x29 overlay: pw = 94, ph = 27 -> cols = 91 (w - 3), rows = 25 (27 - 2)
    let (inline_94, overlay_94, _, _, _, cols_94, rows_94) = pty_layout(94, 29, true, true);
    assert!(!inline_94);
    assert!(overlay_94);
    assert_eq!((cols_94, rows_94), (91, 25));

    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.size = (94, 29);
    s.now = 1.0;
    let fx = code::key(&mut s, &Key::F(6)).expect("F6 handled");
    match fx.as_slice() {
        [msg::Fx::Code(code::Fx::CreatePty { cols, rows, .. })] => {
            assert_eq!((*cols, *rows), (91, 25));
        }
        other => panic!("expected fitted CreatePty(91, 25), got {other:?}"),
    }

    // Mark PTY created and resize window to 152x42 -> poll emits PtyResize(68, 8).
    code::apply(
        &mut s,
        code::Msg::PtyCreated {
            pty_id: "pty-94".to_owned(),
            cols: 91,
            rows: 25,
        },
    );
    s.size = (152, 42);
    s.code.pty.open_overlay = false;
    s.now = 2.0;
    let rfx = code::poll(&mut s);
    match rfx.as_slice() {
        [msg::Fx::Code(code::Fx::PtyResize {
            pty_id, cols, rows, ..
        })] => {
            assert_eq!(pty_id, "pty-94");
            assert_eq!((*cols, *rows), (68, 8));
        }
        other => panic!("expected PtyResize(68, 8), got {other:?}"),
    }
}

#[test]
fn c3_04_ctrl_p_in_code_searches_files_index() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.overlay = Some(Overlay::Search);
    s.search_files_only = true;
    s.code.files_index = vec!["src/main.rs".to_owned(), "src/lib.rs".to_owned()];
    s.data.files.push(FileRow {
        id: "f1".to_owned(),
        name: "report.xlsx".to_owned(),
        kind: "xlsx".to_owned(),
        vpath: "/docs/report.xlsx".to_owned(),
        role: "produced".to_owned(),
        artifact_id: None,
        thread_id: None,
    });

    let items = palette_items(&s);
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|it| it.label == "src/lib.rs"));
    assert!(!items.iter().any(|it| it.label == "report.xlsx"));
    assert!(matches!(
        &items[1].action,
        PaletteAction::OpenCodeFile(p) if p == "src/lib.rs"
    ));

    let fx = apply_palette_item(&mut s, 1);
    match fx.as_slice() {
        [msg::Fx::Code(code::Fx::FetchFile { path, .. })] => assert_eq!(path, "src/lib.rs"),
        other => panic!("expected FetchFile(src/lib.rs), got {other:?}"),
    }
}

#[test]
fn c3_05_inline_pty_has_focus_hit_and_f6_keeps_overlay_false_at_100x29() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.size = (100, 29);
    let fx = code::key(&mut s, &Key::F(6)).expect("F6 handled");
    assert!(s.code.pty.focused);
    assert!(
        !s.code.pty.open_overlay,
        "inline terminal at 100x29 must not force open_overlay = true"
    );
    assert!(matches!(
        fx.first(),
        Some(msg::Fx::Code(code::Fx::CreatePty { .. }))
    ));

    let canvas = render(&mut s, 100, 29);
    // Inline terminal sits at bottom above status bar (y = 29 - 1 - 7 = 21).
    let hit = canvas.at(10, 23);
    assert_eq!(hit, Some(&msg::Act::Code(code::Act::FocusPty)));
}

#[test]
fn c3_06_switching_session_clears_stale_state_and_closes_old_pty() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.session_id = Some("sess-old".to_owned());
    s.code.stream_delta_buf = "stale partial".to_owned();
    s.code.last_user_prompt = Some("old prompt".to_owned());
    s.code.last_build_output = Some("old output".to_owned());
    s.code.pending_run_cmd = Some("ls\r".to_owned());
    s.code.editor_scroll = 15;
    s.code.conv_scroll = 8;
    s.code.diff_scroll = 4;
    s.code.status_note = Some("old error".to_owned());
    s.code
        .pty
        .reset_for_new_session("pty-old".to_owned(), 8, 68);

    let fx = code::apply(
        &mut s,
        code::Msg::Session(CodeSessionInfo {
            session_id: "sess-new".to_owned(),
            repo_root: "/repo/demo".to_owned(),
            pinned_file: None,
            created_at: None,
            git_branch: Some("main".to_owned()),
            active: Some(true),
        }),
    );

    assert!(s.code.stream_delta_buf.is_empty());
    assert!(s.code.last_user_prompt.is_none());
    assert!(s.code.last_build_output.is_none());
    assert!(s.code.pending_run_cmd.is_none());
    assert_eq!(s.code.editor_scroll, 0);
    assert_eq!(s.code.conv_scroll, 0);
    assert_eq!(s.code.diff_scroll, 0);
    assert!(s.code.status_note.is_none());
    assert!(s.code.pty.pty_id.is_none());
    assert!(fx.iter().any(|f| matches!(
        f,
        msg::Fx::Code(code::Fx::ClosePty { session_id, pty_id })
            if session_id == "sess-old" && pty_id == "pty-old"
    )));
}

#[tokio::test]
async fn c3_07_cancel_turn_error_keeps_active_turn_true() {
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    let app = Router::new().route(
        "/api/code/sessions/{id}/cancel",
        post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = DaemonClient::new(format!("http://{addr}"), "test-token").expect("client");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = Ctx::new(client, tx, PathBuf::from("/tmp/maos-test-prefs.toml"));

    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.active_turn = true;

    code::run(
        code::Fx::CancelTurn {
            session_id: "cs-test".to_owned(),
        },
        ctx,
    )
    .await;

    let msg = rx.recv().await.expect("expected toast message");
    assert!(
        matches!(msg, msg::Msg::Toast(msg::Tone::Warn, _)),
        "expected warning toast, got {msg:?}"
    );
    s.apply_msg(msg);
    assert!(
        s.code.active_turn,
        "cancel failure must not clear active_turn"
    );
}

#[test]
fn c3_09_pty_nocolor_ascii_is_strictly_ascii_and_distinguishes_focus() {
    let look = sovereign::tui::desk::canvas::Look {
        color: ColorMode::NoColor,
        ascii: true,
    };
    let tones = sovereign::tui::desk::tone::for_theme(ThemeId::Dark);

    let mut pty_idle = code::pty::PtyState::new(6, 40);
    pty_idle.reset_for_new_session("pty-1".to_owned(), 6, 40);
    pty_idle.focused = false;
    let mut c_idle = Canvas::<()>::new(40, 8, tones.canvas, tones, look);
    pty_idle.draw(&mut c_idle, 0, 0, 40, 8);

    let mut pty_focus = code::pty::PtyState::new(6, 40);
    pty_focus.reset_for_new_session("pty-1".to_owned(), 6, 40);
    pty_focus.focused = true;
    let mut c_focus = Canvas::<()>::new(40, 8, tones.canvas, tones, look);
    pty_focus.draw(&mut c_focus, 0, 0, 40, 8);

    for (label, c) in [("idle", &c_idle), ("focus", &c_focus)] {
        for y in 0..8 {
            let row = c.row_text(y);
            assert!(row.is_ascii(), "{label} row {y} leaked non-ASCII: {row:?}");
        }
    }
    assert_ne!(c_idle.row_text(1), c_focus.row_text(1));
    assert!(c_focus.cell(4, 1).is_some_and(|cell| cell.reverse));
}

#[test]
fn c3_11_c3_12_palette_orders_coworkers_preserves_thread_word_delete_and_help_pgdn() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.overlay = Some(Overlay::Search);
    s.data.threads.push(ThreadRow {
        thread_id: "thr-42".to_owned(),
        title: "Quarterly report".to_owned(),
        active_run_id: None,
        waiting_approval: false,
        run_count: 1,
        updated_at: None,
        pinned: false,
        archived: false,
        who: "lead".to_owned(),
    });

    // Empty query includes coworkers and actions before secondary tabs (not truncated at 14).
    let empty_items = palette_items(&s);
    assert!(empty_items.len() > 14);
    let cow_pos = empty_items
        .iter()
        .position(|i| i.kind == "Coworker")
        .expect("coworker visible");
    let tab_pos = empty_items
        .iter()
        .position(|i| matches!(i.action, PaletteAction::GoTab(_, _)))
        .expect("tab present");
    assert!(cow_pos < tab_pos);

    // Selecting a thread preserves exact thread_id.
    s.query = "quarterly".to_owned();
    let matched = palette_items(&s);
    let idx = matched
        .iter()
        .position(|i| matches!(&i.action, PaletteAction::OpenThread { thread_id, .. } if thread_id == "thr-42"))
        .expect("thread item preserves id");
    let _ = apply_palette_item(&mut s, idx);
    assert_eq!(
        s.team
            .selected_thread
            .get("lead")
            .cloned()
            .flatten()
            .as_deref(),
        Some("thr-42")
    );

    // Ctrl+W deletes only trailing word.
    s.overlay = Some(Overlay::Search);
    s.query = "vault daily note".to_owned();
    overlays::handle_key(&mut s, &Key::DeleteWord);
    assert_eq!(s.query, "vault daily ");

    // Help PgDn scrolls instead of closing; Esc closes.
    s.overlay = Some(Overlay::Help);
    s.result = 0;
    overlays::handle_key(&mut s, &Key::PgDn);
    assert_eq!(s.overlay, Some(Overlay::Help));
    assert_eq!(s.result, 8);
    overlays::handle_key(&mut s, &Key::Esc);
    assert_eq!(s.overlay, None);
}

#[test]
fn c6_01_code_config_info_handles_null_repo_root() {
    let parsed: CodeConfigInfo =
        serde_json::from_str(r#"{"enabled":false,"repo_root":null,"context_window":16384}"#)
            .expect("null repo_root must deserialize");
    assert!(!parsed.enabled);
    assert_eq!(parsed.repo_root, "");
    assert_eq!(parsed.context_window, 16384);
}

#[test]
fn c6_09_code_edit_applied_marks_unseen_path_as_added() {
    let mut s = new_code_state(ThemeId::Dark, ColorMode::TrueColor, false);
    s.code.tree.push(FileEntry {
        path: "src/existing.rs".to_owned(),
        name: "existing.rs".to_owned(),
        is_dir: false,
        depth: 1,
        expanded: false,
        mark: None,
    });

    // Unseen path without `create` field -> treated as newly added ('A').
    code::apply(
        &mut s,
        code::Msg::StreamEvent(CodeStreamEvent {
            seq: Some(1),
            event: "code.edit.applied".to_owned(),
            data: json!({ "path": "src/brand_new.rs" }),
        }),
    );
    assert_eq!(s.code.edited_files.get("src/brand_new.rs"), Some(&true));

    // Existing path in tree without `create` field -> treated as modified ('M').
    code::apply(
        &mut s,
        code::Msg::StreamEvent(CodeStreamEvent {
            seq: Some(2),
            event: "code.edit.applied".to_owned(),
            data: json!({ "path": "src/existing.rs" }),
        }),
    );
    assert_eq!(s.code.edited_files.get("src/existing.rs"), Some(&false));
    assert_eq!(s.code.tree[0].mark, Some('M'));
}
