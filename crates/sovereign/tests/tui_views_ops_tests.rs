//! Tests for `sovereign::tui::shell::views::ops`: empty/loading/error/populated
//! states, case-insensitive filtering, selection movement, escape-injection
//! sanitization (CSI, 0x9B, OSC, bidi U+202E/U+061C), ASCII + NoColor safety,
//! `AUDIT TAMPERED` visibility, and `max_cols` width clipping.

use ratatui::text::Line;
use sovereign::tui::shell::theme::{ColorMode, GlyphSet, Theme, ThemeId};
use sovereign::tui::shell::views::ops::{
    render_activity_lines, render_models_lines, render_monitor_lines, render_settings_lines,
    AuditEventRow, ModelRow, NetEventRow, OpsViewData, SETTINGS_ROW_COUNT,
};
use unicode_width::UnicodeWidthStr;

fn lines_to_text(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn max_line_width(lines: &[Line<'_>]) -> usize {
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0)
}

fn assert_clean_ascii(text: &str) {
    assert!(!text.contains('\x1b'), "ESC leaked: {text:?}");
    assert!(!text.contains('\u{009B}'), "C1 CSI leaked: {text:?}");
    assert!(!text.contains('\x07'), "BEL leaked: {text:?}");
    assert!(!text.contains('\u{202E}'), "RLO bidi leaked: {text:?}");
    assert!(!text.contains('\u{061C}'), "ALM bidi leaked: {text:?}");
    assert!(!text.contains("spoof-title"), "OSC title leaked: {text:?}");
    assert!(!text.contains("evil.invalid"), "OSC link leaked: {text:?}");
    assert!(!text.contains('\u{2026}'), "forbidden ellipsis glyph leaked: {text:?}");
    assert!(text.is_ascii(), "non-ASCII leaked: {text:?}");
}

fn populated_data() -> OpsViewData {
    OpsViewData {
        models: vec![
            ModelRow {
                id: "qwen2.5-7b".to_owned(),
                role: "reasoning".to_owned(),
                loaded: true,
                size_label: "4.6 GB".to_owned(),
                ctx_label: "8k".to_owned(),
            },
            ModelRow {
                id: "coder-14b".to_owned(),
                role: "code".to_owned(),
                loaded: false,
                size_label: "8.9 GB".to_owned(),
                ctx_label: "16k".to_owned(),
            },
        ],
        vram_used_mb: 6144,
        vram_total_mb: 16384,
        models_selected: 0,
        net_mode: "air-gapped".to_owned(),
        net_blocked: 3,
        net_allowed: 1,
        net_events: vec![
            NetEventRow {
                ts: "08:01:02".to_owned(),
                dest: "8.8.8.8:443".to_owned(),
                decision: "blocked".to_owned(),
                reason: "egress denied".to_owned(),
            },
            NetEventRow {
                ts: "08:02:04".to_owned(),
                dest: "127.0.0.1:7341".to_owned(),
                decision: "allowed".to_owned(),
                reason: "loopback".to_owned(),
            },
        ],
        audit_ok: Some(true),
        audit_head: Some("abcdef0123456789".to_owned()),
        audit_events: vec![
            AuditEventRow {
                seq: 10,
                ts: "08:00:00".to_owned(),
                kind: "startup".to_owned(),
                summary: "daemon initialized".to_owned(),
            },
            AuditEventRow {
                seq: 11,
                ts: "08:03:00".to_owned(),
                kind: "approval".to_owned(),
                summary: "decision recorded".to_owned(),
            },
        ],
        audit_selected: 1,
        theme_label: "Dark".to_owned(),
        reduced_motion: true,
        ascii_mode: true,
        bell_on_approval: false,
        dry_run_default: true,
        prefs_path: Some("/data/terminal_prefs.json".to_owned()),
        settings_selected: 0,
        loading: false,
        error: None,
    }
}

#[test]
fn empty_loading_and_error_states_render_cleanly() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::NoColor);
    let glyphs = GlyphSet::new(false, true);

    let empty = OpsViewData::default();
    assert!(lines_to_text(&render_models_lines(&empty, &theme, &glyphs, 10, 60, "", 0))
        .contains("No models configured."));
    assert!(lines_to_text(&render_monitor_lines(&empty, &theme, &glyphs, 10, 60, "", 0))
        .contains("No network events recorded."));
    assert!(lines_to_text(&render_activity_lines(&empty, &theme, &glyphs, 10, 60, "", 0))
        .contains("No audit events recorded."));
    let settings_txt = lines_to_text(&render_settings_lines(&empty, &theme, &glyphs, 12, 60, "", 0));
    assert!(settings_txt.contains("theme"));
    assert!(settings_txt.contains("dry_run_default"));

    let loading = OpsViewData {
        loading: true,
        error: Some("daemon timeout".to_owned()),
        ..Default::default()
    };
    for lines in [
        render_models_lines(&loading, &theme, &glyphs, 10, 60, "", 3),
        render_monitor_lines(&loading, &theme, &glyphs, 10, 60, "", 3),
        render_activity_lines(&loading, &theme, &glyphs, 10, 60, "", 3),
        render_settings_lines(&loading, &theme, &glyphs, 10, 60, "", 3),
    ] {
        let txt = lines_to_text(&lines);
        assert!(txt.contains("loading"), "missing loading indicator: {txt}");
        assert!(txt.contains("~"), "reduced_motion must render ~: {txt}");
        assert!(txt.contains("daemon timeout"), "missing error text: {txt}");
        assert_clean_ascii(&txt);
    }

    assert_eq!(render_models_lines(&empty, &theme, &glyphs, 0, 60, "", 0).len(), 0);
    assert_eq!(render_monitor_lines(&empty, &theme, &glyphs, 10, 0, "", 0).len(), 0);
}

#[test]
fn populated_views_filter_and_selection_movement() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::TrueColor);
    let glyphs = GlyphSet::new(true, false);
    let mut data = populated_data();

    data.move_models(10);
    assert_eq!(data.models_selected, 1);
    data.move_models(-5);
    assert_eq!(data.models_selected, 0);

    data.move_audit(-10);
    assert_eq!(data.audit_selected, 0);
    data.move_audit(5);
    assert_eq!(data.audit_selected, 1);

    data.move_settings(99);
    assert_eq!(data.settings_selected, SETTINGS_ROW_COUNT - 1);
    data.move_settings(-99);
    assert_eq!(data.settings_selected, 0);

    let models_txt = lines_to_text(&render_models_lines(&data, &theme, &glyphs, 12, 80, "CODER", 1));
    assert!(models_txt.contains("coder-14b"), "models_txt={models_txt}");
    assert!(!models_txt.contains("qwen2.5-7b"), "filter failed: {models_txt}");
    assert!(models_txt.contains("6.0/16.0 GB"), "VRAM missing: {models_txt}");

    let mon_txt = lines_to_text(&render_monitor_lines(&data, &theme, &glyphs, 12, 80, "BLOCK", 1));
    assert!(mon_txt.contains("8.8.8.8:443"), "mon_txt={mon_txt}");
    assert!(!mon_txt.contains("127.0.0.1:7341"), "filter failed: {mon_txt}");

    let act_txt = lines_to_text(&render_activity_lines(&data, &theme, &glyphs, 12, 80, "STARTUP", 1));
    assert!(act_txt.contains("audit ok"), "act_txt={act_txt}");
    assert!(act_txt.contains("daemon initialized"), "act_txt={act_txt}");
    assert!(!act_txt.contains("decision recorded"), "filter failed: {act_txt}");

    let set_txt = lines_to_text(&render_settings_lines(&data, &theme, &glyphs, 12, 80, "BELL", 1));
    assert!(set_txt.contains("bell_on_approval"), "set_txt={set_txt}");
    assert!(!set_txt.contains("dry_run_default"), "filter failed: {set_txt}");

    let miss_txt = lines_to_text(&render_models_lines(&data, &theme, &glyphs, 12, 80, "nomatch", 1));
    assert!(miss_txt.contains("(no models match filter)"));
}

#[test]
fn audit_tampered_and_violation_remain_prominently_visible() {
    let theme = Theme::new(ThemeId::HighContrast, ColorMode::NoColor);
    let glyphs = GlyphSet::new(false, true);
    let mut data = populated_data();
    data.audit_ok = Some(false);
    data.net_mode = "VIOLATION".to_owned();

    let act = lines_to_text(&render_activity_lines(&data, &theme, &glyphs, 2, 60, "", 0));
    assert!(act.contains("AUDIT TAMPERED"), "act={act}");
    assert_clean_ascii(&act);

    let mon = lines_to_text(&render_monitor_lines(&data, &theme, &glyphs, 2, 60, "", 0));
    assert!(mon.contains("VIOLATION"), "mon={mon}");
    assert_clean_ascii(&mon);
}

#[test]
fn escape_injection_is_sanitized_across_all_ops_views() {
    let evil = "\x1b[31mRED\x1b[0m\u{009B}2J\x1b]0;spoof-title\x07\x1b]8;;https://evil.invalid\x07link\x1b]8;;\x07\u{202E}txt.exe\u{061C}";
    let theme = Theme::new(ThemeId::Light, ColorMode::NoColor);
    let glyphs = GlyphSet::new(false, true);
    let data = OpsViewData {
        models: vec![ModelRow {
            id: format!("m-{evil}"),
            role: format!("code-{evil}"),
            loaded: true,
            size_label: format!("4G-{evil}"),
            ctx_label: format!("8k-{evil}"),
        }],
        net_mode: format!("air-gapped-{evil}"),
        net_events: vec![NetEventRow {
            ts: format!("08:00-{evil}"),
            dest: format!("host-{evil}"),
            decision: format!("blocked-{evil}"),
            reason: format!("why-{evil}"),
        }],
        audit_ok: Some(false),
        audit_head: Some(format!("head-{evil}")),
        audit_events: vec![AuditEventRow {
            seq: 1,
            ts: format!("08:00-{evil}"),
            kind: format!("ev-{evil}"),
            summary: format!("sum-{evil}"),
        }],
        theme_label: format!("dark-{evil}"),
        prefs_path: Some(format!("/tmp/prefs-{evil}")),
        error: Some(format!("boom-{evil}")),
        ..Default::default()
    };

    for lines in [
        render_models_lines(&data, &theme, &glyphs, 20, 120, &format!("f-{evil}"), 0),
        render_monitor_lines(&data, &theme, &glyphs, 20, 120, "", 0),
        render_activity_lines(&data, &theme, &glyphs, 20, 120, "", 0),
        render_settings_lines(&data, &theme, &glyphs, 20, 120, "", 0),
    ] {
        assert_clean_ascii(&lines_to_text(&lines));
    }
}

#[test]
fn width_clipping_and_row_limit_are_strictly_enforced() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::NoColor);
    let glyphs = GlyphSet::new(true, false);
    let data = populated_data();

    for max_cols in [1usize, 8, 20, 32] {
        let max_rows = 4usize;
        for lines in [
            render_models_lines(&data, &theme, &glyphs, max_rows, max_cols, "", 2),
            render_monitor_lines(&data, &theme, &glyphs, max_rows, max_cols, "", 2),
            render_activity_lines(&data, &theme, &glyphs, max_rows, max_cols, "", 2),
            render_settings_lines(&data, &theme, &glyphs, max_rows, max_cols, "", 2),
        ] {
            assert!(lines.len() <= max_rows, "exceeded max_rows={max_rows}: {}", lines.len());
            assert!(
                max_line_width(&lines) <= max_cols,
                "exceeded max_cols={max_cols}: got {}",
                max_line_width(&lines)
            );
        }
    }
}
