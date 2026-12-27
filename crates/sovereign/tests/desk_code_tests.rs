//! Tests for Order 06: Code room and embedded `vt100` terminal area.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::json;
use sovereign::daemon_client::code::{CodeFileReadResult, CodeStreamEvent};
use sovereign::tui::desk::app::render;
use sovereign::tui::desk::canvas::Canvas;
use sovereign::tui::desk::face::FaceSet;
use sovereign::tui::desk::msg::{self, Key, Room};
use sovereign::tui::desk::rooms::code::{
    self, build_editor_command, group_conv_items, parse_diff_preview, CardKind, ConvItem,
    DiffLineKind, GroupedItem, OpenFile, PendingApproval, StepItem,
};
use sovereign::tui::desk::state::{Conn, DeskState};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use std::path::Path;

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
