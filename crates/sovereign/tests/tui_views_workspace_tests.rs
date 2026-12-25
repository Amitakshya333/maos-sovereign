//! Tests for the workspace TUI views (`Inbox`, `Mail`, `Routines`,
//! `Contacts`, `Memory`): empty/loading/error/populated states, strict
//! `/send` and unread markers, filtering, escape sanitization, ASCII /
//! NO_COLOR mode, and width/row clipping.

use ratatui::text::Line;
use sovereign::tui::shell::theme::{ColorMode, GlyphSet, Theme, ThemeId};
use sovereign::tui::shell::views::workspace::{
    render_contacts_lines, render_inbox_lines, render_mail_lines, render_memory_lines,
    render_routines_lines, ContactRow, InboxItemRow, MailMessageRow, MemoryEntryRow, RoutineRow,
    WorkspaceViewData,
};
use unicode_width::UnicodeWidthStr;

fn dark_theme() -> Theme {
    Theme::new(ThemeId::Dark, ColorMode::TrueColor)
}

fn no_color_theme() -> Theme {
    Theme::new(ThemeId::Dark, ColorMode::NoColor)
}

fn unicode_glyphs() -> GlyphSet {
    GlyphSet::new(true, false)
}

fn ascii_glyphs() -> GlyphSet {
    GlyphSet::new(false, false)
}

fn line_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn lines_text(lines: &[Line<'static>]) -> String {
    lines.iter().map(line_text).collect::<Vec<_>>().join("\n")
}

fn line_width(line: &Line<'static>) -> usize {
    line.spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

#[allow(clippy::too_many_arguments)]
fn render_all_lines(
    data: &WorkspaceViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<(&'static str, Vec<Line<'static>>)> {
    vec![
        (
            "inbox",
            render_inbox_lines(data, theme, glyphs, max_rows, max_cols, filter, tick),
        ),
        (
            "mail",
            render_mail_lines(data, theme, glyphs, max_rows, max_cols, filter, tick),
        ),
        (
            "routines",
            render_routines_lines(data, theme, glyphs, max_rows, max_cols, filter, tick),
        ),
        (
            "contacts",
            render_contacts_lines(data, theme, glyphs, max_rows, max_cols, filter, tick),
        ),
        (
            "memory",
            render_memory_lines(data, theme, glyphs, max_rows, max_cols, filter, tick),
        ),
    ]
}

fn populated_data() -> WorkspaceViewData {
    WorkspaceViewData {
        inbox_needs_you: 1,
        inbox_fyi: 1,
        inbox_done: 0,
        inbox_items: vec![
            InboxItemRow {
                id: "inb_strict".to_owned(),
                tab: "needs_you".to_owned(),
                title: "Send invoice email".to_owned(),
                summary: "Review pending email action for email_send.".to_owned(),
                is_strict: true,
                source: "run".to_owned(),
                created_at: "2026-12-25T10:00:00Z".to_owned(),
            },
            InboxItemRow {
                id: "inb_safe".to_owned(),
                tab: "fyi".to_owned(),
                title: "Read weekly notes".to_owned(),
                summary: "Weekly notes are ready".to_owned(),
                is_strict: false,
                source: "run".to_owned(),
                created_at: "2026-12-25T11:00:00Z".to_owned(),
            },
        ],
        brief_date: Some("2026-12-25".to_owned()),
        brief_summary: Some("Brief summary line".to_owned()),
        inbox_selected: 0,
        mail_messages: vec![
            MailMessageRow {
                id: "lm_1".to_owned(),
                folder: "inbox".to_owned(),
                from: "Alice".to_owned(),
                subject: "Invoice ready".to_owned(),
                date: "2026-12-25".to_owned(),
                unread: true,
                snippet: "Invoice snippet".to_owned(),
            },
            MailMessageRow {
                id: "lm_2".to_owned(),
                folder: "inbox".to_owned(),
                from: "Bob".to_owned(),
                subject: "Weekly notes".to_owned(),
                date: "2026-12-24".to_owned(),
                unread: false,
                snippet: "Notes snippet".to_owned(),
            },
        ],
        mail_accounts: 2,
        mail_peers: 1,
        mail_preview_body: Some("Hello preview body\nsecond line".to_owned()),
        mail_selected: 0,
        routines: vec![
            RoutineRow {
                id: "rt_1".to_owned(),
                bot_id: "lead".to_owned(),
                title: "Morning checks".to_owned(),
                schedule: "0 9 * * *".to_owned(),
                enabled: true,
                next_run_at: Some("2026-12-26T09:00:00Z".to_owned()),
                last_status: Some("completed".to_owned()),
            },
            RoutineRow {
                id: "rt_2".to_owned(),
                bot_id: "ops".to_owned(),
                title: "Evening report".to_owned(),
                schedule: "0 18 * * *".to_owned(),
                enabled: false,
                next_run_at: None,
                last_status: None,
            },
        ],
        routines_selected: 0,
        contacts: vec![
            ContactRow {
                id: 42,
                name: "Priya Nair".to_owned(),
                email: "priya@example.local".to_owned(),
                role: "supervisor".to_owned(),
                aliases: "priya".to_owned(),
                source: "manual".to_owned(),
            },
            ContactRow {
                id: 7,
                name: "Bob Stone".to_owned(),
                email: "bob@example.local".to_owned(),
                role: "analyst".to_owned(),
                aliases: "bob".to_owned(),
                source: "manual".to_owned(),
            },
        ],
        contacts_selected: 0,
        memory_entries: vec![
            MemoryEntryRow {
                id: 1,
                kind: "fact".to_owned(),
                key: "project".to_owned(),
                value: "Project status is green".to_owned(),
                target: "user".to_owned(),
                inclusion: "always".to_owned(),
                updated_at: "2026-12-25T10:00:00Z".to_owned(),
            },
            MemoryEntryRow {
                id: 2,
                kind: "person".to_owned(),
                key: "alice".to_owned(),
                value: "Alice leads the weekly review".to_owned(),
                target: "user".to_owned(),
                inclusion: "always".to_owned(),
                updated_at: "2026-12-25T11:00:00Z".to_owned(),
            },
        ],
        memory_journal_count: 3,
        memory_selected: 0,
        loading: false,
        error: None,
    }
}

fn assert_sanitized(text: &str) {
    assert!(!text.contains('\u{1b}'), "ESC leaked: {text:?}");
    assert!(!text.contains('\u{009b}'), "C1 CSI leaked: {text:?}");
    assert!(!text.contains('\u{07}'), "BEL leaked: {text:?}");
    assert!(!text.contains('\u{202e}'), "bidi RLO leaked: {text:?}");
    assert!(!text.contains('\u{061c}'), "bidi ALM leaked: {text:?}");
    assert!(
        !text.contains("evil.invalid"),
        "OSC payload leaked: {text:?}"
    );
    assert!(!text.contains("spoof"), "OSC title leaked: {text:?}");
}

#[test]
fn all_views_empty_state() {
    let data = WorkspaceViewData::default();
    let theme = dark_theme();
    let glyphs = unicode_glyphs();
    let rendered = render_all_lines(&data, &theme, &glyphs, 10, 80, "", 0);
    let expected = [
        ("inbox", "No inbox items."),
        ("mail", "No mail messages."),
        ("routines", "No routines."),
        ("contacts", "No contacts."),
        ("memory", "No memory entries."),
    ];
    assert_eq!(rendered.len(), expected.len());
    for ((name, lines), (_, empty_text)) in rendered.iter().zip(expected.iter()) {
        let text = lines_text(lines);
        assert!(
            text.contains(empty_text),
            "{name} missing empty state {empty_text:?}:\n{text}"
        );
        assert!(!lines.is_empty(), "{name} rendered no lines");
        assert!(lines.len() <= 10, "{name} exceeded max_rows");
        for line in lines {
            assert!(line_width(line) <= 80, "{name} exceeded max_cols: {text:?}");
        }
    }
}

#[test]
fn all_views_loading_state_uses_spinner_and_reduced_motion() {
    let theme = dark_theme();
    let glyphs = unicode_glyphs();
    let data = WorkspaceViewData {
        loading: true,
        ..Default::default()
    };
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 10, 80, "", 0) {
        let text = lines_text(&lines);
        assert!(text.contains("Loading"), "{name} missing loading:\n{text}");
        assert!(
            text.contains(glyphs.running_frame(0)),
            "{name} missing spinner frame:\n{text}"
        );
    }

    let reduced = GlyphSet::new(true, true);
    let lines = render_inbox_lines(&data, &theme, &reduced, 10, 80, "", 99);
    let text = lines_text(&lines);
    assert!(
        text.contains("~ Loading"),
        "reduced motion spinner:\n{text}"
    );
}

#[test]
fn all_views_error_state_is_sanitized() {
    let evil = "boom \u{1b}[31mRED\u{1b}[0m\u{1b}]8;;https://evil.invalid\u{07}LINK\u{202e}txt.exe";
    let data = WorkspaceViewData {
        error: Some(evil.to_owned()),
        ..Default::default()
    };
    let theme = dark_theme();
    let glyphs = unicode_glyphs();
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 10, 120, "", 0) {
        let text = lines_text(&lines);
        assert!(
            text.contains("error:"),
            "{name} missing error label:\n{text}"
        );
        assert!(text.contains("boom REDLINKtxt.exe"), "{name}:\n{text}");
        assert_sanitized(&text);
    }
}

#[test]
fn populated_inbox_marks_strict_and_shows_brief() {
    let data = populated_data();
    let lines = render_inbox_lines(&data, &dark_theme(), &unicode_glyphs(), 20, 100, "", 0);
    let text = lines_text(&lines);
    assert!(text.contains("Inbox"), "text:\n{text}");
    assert!(text.contains("needs_you 1"), "text:\n{text}");
    assert!(text.contains("Send invoice email"), "text:\n{text}");
    assert_eq!(
        text.matches("[strict: /send]").count(),
        1,
        "strict marker must appear once:\n{text}"
    );
    assert!(text.contains("Read weekly notes"), "text:\n{text}");
    assert!(text.contains("Brief 2026-12-25"), "text:\n{text}");
    assert!(text.contains("Brief summary line"), "text:\n{text}");
    assert!(
        text.contains("\u{203a} inb_strict"),
        "selected strict row must carry the active marker:\n{text}"
    );
}

#[test]
fn populated_mail_marks_unread_and_shows_preview() {
    let data = populated_data();
    let lines = render_mail_lines(&data, &dark_theme(), &unicode_glyphs(), 20, 100, "", 0);
    let text = lines_text(&lines);
    assert_eq!(text.matches("[unread]").count(), 1, "text:\n{text}");
    assert!(text.contains("Alice"), "text:\n{text}");
    assert!(text.contains("Invoice ready"), "text:\n{text}");
    assert!(text.contains("Bob"), "text:\n{text}");
    assert!(text.contains("Preview: Invoice ready"), "text:\n{text}");
    assert!(text.contains("Hello preview body"), "text:\n{text}");
    assert!(text.contains("second line"), "text:\n{text}");
    assert!(text.contains("2 accounts"), "text:\n{text}");
    assert!(text.contains("1 peers"), "text:\n{text}");
}

#[test]
fn populated_routines_contacts_and_memory_render_rows() {
    let data = populated_data();
    let theme = dark_theme();
    let glyphs = unicode_glyphs();

    let text = lines_text(&render_routines_lines(
        &data, &theme, &glyphs, 20, 100, "", 0,
    ));
    assert!(text.contains("Morning checks"), "text:\n{text}");
    assert!(text.contains("enabled"), "text:\n{text}");
    assert!(text.contains("schedule 0 9 * * *"), "text:\n{text}");
    assert!(text.contains("next 2026-12-26T09:00:00Z"), "text:\n{text}");
    assert!(text.contains("last completed"), "text:\n{text}");
    assert!(text.contains("Evening report"), "text:\n{text}");
    assert!(text.contains("disabled"), "text:\n{text}");

    let text = lines_text(&render_contacts_lines(
        &data, &theme, &glyphs, 20, 100, "", 0,
    ));
    assert!(text.contains("Priya Nair"), "text:\n{text}");
    assert!(text.contains("priya@example.local"), "text:\n{text}");
    assert!(text.contains("role supervisor"), "text:\n{text}");
    assert!(text.contains("Bob Stone"), "text:\n{text}");

    let text = lines_text(&render_memory_lines(&data, &theme, &glyphs, 20, 100, "", 0));
    assert!(text.contains("Project status is green"), "text:\n{text}");
    assert!(
        text.contains("Alice leads the weekly review"),
        "text:\n{text}"
    );
    assert!(text.contains("3 journal"), "text:\n{text}");
    assert!(text.contains("target user"), "text:\n{text}");
}

#[test]
fn filters_apply_per_view() {
    let data = populated_data();
    let theme = dark_theme();
    let glyphs = unicode_glyphs();

    let text = lines_text(&render_inbox_lines(
        &data, &theme, &glyphs, 20, 100, "weekly", 0,
    ));
    assert!(text.contains("Read weekly notes"), "text:\n{text}");
    assert!(!text.contains("Send invoice email"), "text:\n{text}");

    let text = lines_text(&render_inbox_lines(
        &data, &theme, &glyphs, 20, 100, "strict", 0,
    ));
    assert!(text.contains("Send invoice email"), "text:\n{text}");
    assert!(text.contains("[strict: /send]"), "text:\n{text}");
    assert!(!text.contains("Read weekly notes"), "text:\n{text}");

    let text = lines_text(&render_mail_lines(
        &data, &theme, &glyphs, 20, 100, "bob", 0,
    ));
    assert!(text.contains("Weekly notes"), "text:\n{text}");
    assert!(!text.contains("Alice"), "text:\n{text}");
    assert!(
        !text.contains("Hello preview body"),
        "preview of the filtered-out selected message must hide:\n{text}"
    );

    let text = lines_text(&render_routines_lines(
        &data, &theme, &glyphs, 20, 100, "evening", 0,
    ));
    assert!(text.contains("Evening report"), "text:\n{text}");
    assert!(!text.contains("Morning checks"), "text:\n{text}");

    let text = lines_text(&render_contacts_lines(
        &data, &theme, &glyphs, 20, 100, "bob", 0,
    ));
    assert!(text.contains("Bob Stone"), "text:\n{text}");
    assert!(!text.contains("Priya Nair"), "text:\n{text}");

    let text = lines_text(&render_memory_lines(
        &data, &theme, &glyphs, 20, 100, "alice", 0,
    ));
    assert!(
        text.contains("Alice leads the weekly review"),
        "text:\n{text}"
    );
    assert!(!text.contains("Project status is green"), "text:\n{text}");

    let text = lines_text(&render_inbox_lines(
        &data,
        &theme,
        &glyphs,
        20,
        100,
        "zzzz-no-match",
        0,
    ));
    assert!(
        text.contains("(no inbox items match filter)"),
        "text:\n{text}"
    );
    assert!(!text.contains("Send invoice email"), "text:\n{text}");
}

#[test]
fn escape_injection_is_sanitized_in_every_view() {
    let evil = "ok\u{1b}[31mRED\u{1b}[0m\u{1b}]8;;https://evil.invalid\u{07}LINK\u{202e}txt.exe\nsecond\tline";
    let data = WorkspaceViewData {
        inbox_items: vec![InboxItemRow {
            id: "inb_1".to_owned(),
            tab: "needs_you".to_owned(),
            title: evil.to_owned(),
            summary: evil.to_owned(),
            is_strict: true,
            source: evil.to_owned(),
            created_at: evil.to_owned(),
        }],
        brief_date: Some(evil.to_owned()),
        brief_summary: Some(evil.to_owned()),
        mail_messages: vec![MailMessageRow {
            id: "lm_1".to_owned(),
            folder: evil.to_owned(),
            from: evil.to_owned(),
            subject: evil.to_owned(),
            date: evil.to_owned(),
            unread: true,
            snippet: evil.to_owned(),
        }],
        mail_preview_body: Some(evil.to_owned()),
        routines: vec![RoutineRow {
            id: "rt_1".to_owned(),
            bot_id: evil.to_owned(),
            title: evil.to_owned(),
            schedule: evil.to_owned(),
            enabled: true,
            next_run_at: Some(evil.to_owned()),
            last_status: Some(evil.to_owned()),
        }],
        contacts: vec![ContactRow {
            id: 42,
            name: evil.to_owned(),
            email: evil.to_owned(),
            role: evil.to_owned(),
            aliases: evil.to_owned(),
            source: evil.to_owned(),
        }],
        memory_entries: vec![MemoryEntryRow {
            id: 1,
            kind: evil.to_owned(),
            key: evil.to_owned(),
            value: evil.to_owned(),
            target: evil.to_owned(),
            inclusion: evil.to_owned(),
            updated_at: evil.to_owned(),
        }],
        error: Some(evil.to_owned()),
        ..Default::default()
    };
    let theme = dark_theme();
    let glyphs = unicode_glyphs();
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 40, 140, "", 0) {
        let text = lines_text(&lines);
        assert_sanitized(&text);
        assert!(
            text.contains("okREDLINKtxt.exe"),
            "{name} must keep sanitized text:\n{text}"
        );
    }
}

#[test]
fn ascii_and_no_color_mode_has_plain_ascii_content() {
    let data = populated_data();
    let theme = no_color_theme();
    let glyphs = ascii_glyphs();
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 30, 100, "", 0) {
        let text = lines_text(&lines);
        assert!(
            text.is_ascii(),
            "{name} must be ASCII in ascii mode:\n{text}"
        );
        assert!(!text.contains('\u{1b}'), "{name} leaked ESC: {text:?}");
    }
    let inbox = lines_text(&render_inbox_lines(&data, &theme, &glyphs, 20, 100, "", 0));
    assert!(inbox.contains("> inb_strict"), "ascii marker:\n{inbox}");
    assert!(inbox.contains("[strict: /send]"), "inbox:\n{inbox}");
    let mail = lines_text(&render_mail_lines(&data, &theme, &glyphs, 20, 100, "", 0));
    assert!(mail.contains("> [unread]"), "mail:\n{mail}");
    let routines = lines_text(&render_routines_lines(
        &data, &theme, &glyphs, 20, 100, "", 0,
    ));
    assert!(routines.contains("> + rt_1"), "routines:\n{routines}");
}

#[test]
fn width_and_row_limits_clip_every_view() {
    let data = populated_data();
    let theme = dark_theme();
    let glyphs = unicode_glyphs();

    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 50, 16, "", 0) {
        assert!(!lines.is_empty(), "{name} rendered nothing");
        assert!(lines.len() <= 50, "{name} exceeded rows");
        for line in &lines {
            assert!(
                line_width(line) <= 16,
                "{name} line exceeded 16 cols: {:?}",
                line_text(line)
            );
        }
    }

    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 3, 100, "", 0) {
        assert_eq!(lines.len(), 3, "{name} must truncate to max_rows");
    }

    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 0, 100, "", 0) {
        assert!(lines.is_empty(), "{name} with max_rows=0 must be empty");
    }
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 10, 0, "", 0) {
        assert!(lines.is_empty(), "{name} with max_cols=0 must be empty");
    }
}

#[test]
fn selected_index_out_of_range_is_tolerated() {
    let mut data = populated_data();
    data.inbox_selected = 99;
    data.mail_selected = 99;
    data.routines_selected = 99;
    data.contacts_selected = 99;
    data.memory_selected = 99;
    let theme = dark_theme();
    let glyphs = unicode_glyphs();
    for (name, lines) in render_all_lines(&data, &theme, &glyphs, 20, 100, "", 0) {
        let text = lines_text(&lines);
        assert!(
            !text.contains('\u{203a}'),
            "{name} must not mark an out-of-range selection:\n{text}"
        );
    }
}
