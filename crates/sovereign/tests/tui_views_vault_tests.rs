//! Tests for the Phase 4 Vault view (`tui::shell::views::vault`):
//! all 8 sub-tabs, discovery banner, empty/loading/error states, filtering,
//! escape sanitization, ASCII mode, selection, and width clipping.

use ratatui::style::Color;
use ratatui::text::Line;
use sovereign::tui::shell::theme::{ColorMode, GlyphSet, Theme, ThemeId};
use sovereign::tui::shell::views::vault::{
    render_vault_lines, VaultBacklinkRow, VaultCalendarRow, VaultGraphEdge, VaultSearchHitRow,
    VaultSourceRow, VaultSubTab, VaultTagRow, VaultTreeRow, VaultViewData,
};
use unicode_width::UnicodeWidthStr;

fn theme() -> Theme {
    Theme::new(ThemeId::Dark, ColorMode::TrueColor)
}

fn glyphs() -> GlyphSet {
    GlyphSet::new(true, false)
}

fn sample_data() -> VaultViewData {
    VaultViewData {
        sub_tab: VaultSubTab::Sources,
        discovery_has_domain: true,
        discovery_confirmed: true,
        discovery_sources_profiled: 2,
        sources: vec![
            VaultSourceRow {
                source_id: "src_ops".to_owned(),
                scope: "operations".to_owned(),
                kind: "watched_folder".to_owned(),
                location: "/srv/ops".to_owned(),
                clearance: "internal".to_owned(),
                enabled: true,
            },
            VaultSourceRow {
                source_id: "src_research".to_owned(),
                scope: "research".to_owned(),
                kind: "watched_folder".to_owned(),
                location: "/srv/research".to_owned(),
                clearance: "confidential".to_owned(),
                enabled: false,
            },
        ],
        tree_entries: vec![
            VaultTreeRow {
                scope: "operations".to_owned(),
                path: "ops".to_owned(),
                depth: 0,
                is_dir: true,
            },
            VaultTreeRow {
                scope: "operations".to_owned(),
                path: "ops/intro.md".to_owned(),
                depth: 1,
                is_dir: false,
            },
            VaultTreeRow {
                scope: "operations".to_owned(),
                path: "ops/deep/nested.md".to_owned(),
                depth: 2,
                is_dir: false,
            },
        ],
        note_path: Some("ops/intro.md".to_owned()),
        note_title: Some("Intro".to_owned()),
        note_body: Some("# Intro\n\nHello vault body.".to_owned()),
        backlinks: vec![VaultBacklinkRow {
            from_path: "ops/other.md".to_owned(),
            context: "see intro for details".to_owned(),
        }],
        tags: vec![
            VaultTagRow { tag: "ops".to_owned(), count: 2, scope: "operations".to_owned() },
            VaultTagRow { tag: "research".to_owned(), count: 1, scope: "research".to_owned() },
        ],
        graph_nodes: vec!["ops/intro.md".to_owned(), "ops/other.md".to_owned()],
        graph_edges: vec![VaultGraphEdge {
            from: "ops/other.md".to_owned(),
            to: "ops/intro.md".to_owned(),
            label: "links".to_owned(),
        }],
        calendar_month: Some("2026-03".to_owned()),
        calendar_entries: vec![VaultCalendarRow {
            date: "2026-03-02".to_owned(),
            title: "Weekly digest".to_owned(),
            scope: "operations".to_owned(),
        }],
        search_query: Some("hello".to_owned()),
        search_hits: vec![VaultSearchHitRow {
            path: "ops/intro.md".to_owned(),
            score: 0.87,
            snippet: "hello vault world".to_owned(),
        }],
        selected: 0,
        loading: false,
        error: None,
    }
}

fn texts(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.clone().into_owned())
                .collect::<String>()
        })
        .collect()
}

fn render(data: &VaultViewData, cols: usize, rows: usize, filter: &str) -> Vec<String> {
    texts(&render_vault_lines(data, &theme(), &glyphs(), rows, cols, filter, 0))
}

fn render_text(data: &VaultViewData, cols: usize, rows: usize, filter: &str) -> String {
    render(data, cols, rows, filter).join("\n")
}

fn assert_clean(text: &str) {
    assert!(!text.contains('\x1b'), "raw ESC leaked:\n{text}");
    for ch in text.chars() {
        assert!(ch == '\n' || !ch.is_control(), "control {ch:?} leaked:\n{text}");
        assert_ne!(ch, '\u{202E}', "bidi leaked:\n{text}");
        assert_ne!(ch, '\u{061C}', "bidi mark leaked:\n{text}");
        assert_ne!(ch, '\u{009B}', "C1 CSI leaked:\n{text}");
        assert_ne!(ch, '\u{2066}', "bidi isolate leaked:\n{text}");
    }
}

#[test]
fn subtab_order_labels_and_wraparound() {
    let labels: Vec<&str> = VaultSubTab::ALL.iter().map(|tab| tab.label()).collect();
    assert_eq!(
        labels,
        vec!["Sources", "Tree", "Note", "Backlinks", "Tags", "Graph", "Calendar", "Search"]
    );
    assert_eq!(VaultSubTab::Sources.next(), VaultSubTab::Tree);
    assert_eq!(VaultSubTab::Search.next(), VaultSubTab::Sources);
    assert_eq!(VaultSubTab::Sources.prev(), VaultSubTab::Search);
    assert_eq!(VaultSubTab::Tree.prev(), VaultSubTab::Sources);
    assert_eq!(VaultViewData::default().sub_tab, VaultSubTab::Sources);
}

#[test]
fn next_and_prev_tab_methods_reset_selection() {
    let mut data = sample_data();
    data.selected = 1;
    data.next_tab();
    assert_eq!(data.sub_tab, VaultSubTab::Tree);
    assert_eq!(data.selected, 0);
    data.prev_tab();
    assert_eq!(data.sub_tab, VaultSubTab::Sources);
    data.prev_tab();
    assert_eq!(data.sub_tab, VaultSubTab::Search);
}

#[test]
fn move_selection_clamps_to_active_list() {
    let mut data = sample_data();
    data.move_selection(1);
    assert_eq!(data.selected, 1);
    data.move_selection(9);
    assert_eq!(data.selected, 1, "clamped to last source");
    data.move_selection(-9);
    assert_eq!(data.selected, 0);

    // Empty list: selection stays at 0.
    let mut empty = VaultViewData::default();
    empty.move_selection(1);
    assert_eq!(empty.selected, 0);

    // Graph combines nodes + edges (2 + 1 = 3).
    let mut graph = sample_data();
    graph.sub_tab = VaultSubTab::Graph;
    graph.move_selection(10);
    assert_eq!(graph.selected, 2);
}

#[test]
fn all_eight_subtabs_render_their_body() {
    let expectations: Vec<(VaultSubTab, &str)> = vec![
        (VaultSubTab::Sources, "src_ops"),
        (VaultSubTab::Tree, "ops/intro.md"),
        (VaultSubTab::Note, "Hello vault body."),
        (VaultSubTab::Backlinks, "ops/other.md"),
        (VaultSubTab::Tags, "research"),
        (VaultSubTab::Graph, "ops/intro.md"),
        (VaultSubTab::Calendar, "2026-03-02"),
        (VaultSubTab::Search, "hello vault world"),
    ];
    for (tab, needle) in expectations {
        let mut data = sample_data();
        data.sub_tab = tab;
        let text = render_text(&data, 110, 30, "");
        assert!(text.contains(tab.label()), "tab bar missing {}:\n{text}", tab.label());
        assert!(text.contains(needle), "body for {tab:?} missing {needle}:\n{text}");
    }
}

#[test]
fn sources_body_shows_all_fields() {
    let text = render_text(&sample_data(), 110, 30, "");
    for needle in ["src_ops", "operations", "watched_folder", "internal", "enabled", "/srv/ops"] {
        assert!(text.contains(needle), "missing {needle}:\n{text}");
    }
    assert!(text.contains("src_research"));
    assert!(text.contains("disabled"));
}

#[test]
fn tree_body_uses_ascii_connectors_and_dir_suffix() {
    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Tree;
    let lines = render(&data, 110, 30, "");
    let text = lines.join("\n");
    assert!(text.contains("ops/"), "dir suffix:\n{text}");
    assert!(text.contains("|-- ops/intro.md"), "depth-1 connector:\n{text}");
    assert!(text.contains("|  |-- ops/deep/nested.md"), "depth-2 connector:\n{text}");
    assert!(text.contains("[operations]"), "scope tag:\n{text}");
}

#[test]
fn note_body_shows_path_title_and_multiline_body() {
    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Note;
    let lines = render(&data, 110, 30, "");
    let text = lines.join("\n");
    assert!(text.contains("ops/intro.md"), "{text}");
    assert!(text.contains("Intro"), "{text}");
    assert!(lines.iter().any(|line| line.trim() == "# Intro"), "body line 1:\n{text}");
    assert!(
        lines.iter().any(|line| line.trim() == "Hello vault body."),
        "body line 3:\n{text}"
    );
}

#[test]
fn graph_body_shows_unicode_arrow_and_edge_label() {
    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Graph;
    let text = render_text(&data, 110, 30, "");
    assert!(text.contains("Nodes (2)"), "{text}");
    assert!(text.contains("Edges (1)"), "{text}");
    assert!(
        text.contains("ops/other.md \u{2192} ops/intro.md (links)"),
        "unicode arrow line:\n{text}"
    );
}

#[test]
fn calendar_and_search_bodies_show_headers() {
    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Calendar;
    let text = render_text(&data, 110, 30, "");
    assert!(text.contains("2026-03"), "month line:\n{text}");
    assert!(text.contains("Weekly digest"), "{text}");

    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Search;
    let text = render_text(&data, 110, 30, "");
    assert!(text.contains("hello"), "query line:\n{text}");
    assert!(text.contains("score=0.87"), "{text}");
}

#[test]
fn discovery_strip_states() {
    // Confirmed: no onboarding hint.
    let confirmed = sample_data();
    let text = render_text(&confirmed, 110, 30, "");
    assert!(text.contains("Discovery: confirmed"), "{text}");
    assert!(text.contains("2 sources profiled"), "{text}");
    assert!(!text.contains("Onboarding"), "{text}");

    // Draft ready but unconfirmed: onboarding hint.
    let mut draft = sample_data();
    draft.discovery_confirmed = false;
    draft.discovery_has_domain = true;
    let text = render_text(&draft, 110, 30, "");
    assert!(text.contains("draft ready"), "{text}");
    assert!(text.contains("Onboarding"), "{text}");

    // No domain yet: onboarding hint.
    let mut none = sample_data();
    none.discovery_confirmed = false;
    none.discovery_has_domain = false;
    let text = render_text(&none, 110, 30, "");
    assert!(text.contains("no domain yet"), "{text}");
    assert!(text.contains("Onboarding"), "{text}");
    assert!(text.contains("2 profiled"), "{text}");
}

#[test]
fn empty_states_for_every_subtab() {
    let expectations: Vec<(VaultSubTab, &str)> = vec![
        (VaultSubTab::Sources, "No vault sources."),
        (VaultSubTab::Tree, "No vault tree entries."),
        (VaultSubTab::Note, "No note selected."),
        (VaultSubTab::Backlinks, "No backlinks."),
        (VaultSubTab::Tags, "No tags."),
        (VaultSubTab::Graph, "No graph data."),
        (VaultSubTab::Calendar, "No calendar entries."),
        (VaultSubTab::Search, "No search hits."),
    ];
    for (tab, needle) in expectations {
        let mut data = VaultViewData::default();
        data.sub_tab = tab;
        data.discovery_confirmed = true;
        let text = render_text(&data, 90, 20, "");
        assert!(text.contains(needle), "{tab:?}:\n{text}");
    }
}

#[test]
fn loading_state_replaces_body_with_spinner() {
    let mut data = sample_data();
    data.loading = true;
    let lines = render_vault_lines(&data, &theme(), &glyphs(), 20, 90, "", 3);
    let text = texts(&lines).join("\n");
    assert!(text.contains("Loading vault"), "{text}");
    assert!(text.contains(glyphs().running_frame(3)), "{text}");
    assert!(!text.contains("src_ops"), "body must be replaced while loading:\n{text}");
}

#[test]
fn error_state_replaces_body_and_collapses_newlines() {
    let mut data = sample_data();
    data.error = Some("vault unavailable\nretry later".to_owned());
    let text = render_text(&data, 90, 20, "");
    assert!(text.contains("Error: vault unavailable retry later"), "{text}");
    assert!(text.contains("Press r to retry."), "{text}");
    assert!(!text.contains("src_ops"), "body must be replaced on error:\n{text}");
}

#[test]
fn filter_narrows_rows_and_shows_indicator() {
    let text = render_text(&sample_data(), 110, 30, "research");
    assert!(text.contains("filter: research"), "{text}");
    assert!(text.contains("src_research"), "{text}");
    assert!(!text.contains("src_ops"), "non-matching source must be hidden:\n{text}");

    let text = render_text(&sample_data(), 110, 30, "zzz-no-match");
    assert!(text.contains("(no sources match filter)"), "{text}");

    // Filter also applies to tags/search bodies.
    let mut tags = sample_data();
    tags.sub_tab = VaultSubTab::Tags;
    let text = render_text(&tags, 110, 30, "operations");
    assert!(text.contains("(2)"), "{text}");
    assert!(!text.contains("research"), "{text}");
}

#[test]
fn escape_injection_is_sanitized_on_every_tab() {
    let evil = "ok\x1b[31mRED\x1b[0m \u{009B}31mC1 \x1b]0;spoof\x07OSC \x1bPdcs\x1b\\ \u{202E}txt.exe \u{061C}bidi \u{2066}iso";
    let mut data = sample_data();
    data.sources[0].location = evil.to_owned();
    data.sources[0].source_id = evil.to_owned();
    data.tree_entries[1].path = evil.to_owned();
    data.note_body = Some(evil.to_owned());
    data.note_title = Some(evil.to_owned());
    data.backlinks[0].context = evil.to_owned();
    data.tags[0].tag = evil.to_owned();
    data.graph_nodes[0] = evil.to_owned();
    data.graph_edges[0].label = evil.to_owned();
    data.calendar_entries[0].title = evil.to_owned();
    data.search_hits[0].snippet = evil.to_owned();
    data.error = None;

    for tab in VaultSubTab::ALL {
        data.sub_tab = tab;
        let text = render_text(&data, 120, 40, "");
        assert_clean(&text);
        assert!(text.contains("RED"), "{tab:?} sanitization:\n{text}");
        assert!(text.contains("txt.exe"), "{tab:?} sanitization:\n{text}");
    }

    // Filter text itself is sanitized too.
    let text = render_text(&data, 120, 40, evil);
    assert_clean(&text);
}

#[test]
fn ascii_mode_has_no_non_ascii_and_uses_ascii_arrow() {
    let ascii_glyphs = GlyphSet::new(false, false);
    for tab in VaultSubTab::ALL {
        let mut data = sample_data();
        data.sub_tab = tab;
        let lines = render_vault_lines(&data, &theme(), &ascii_glyphs, 30, 110, "", 0);
        let text = texts(&lines).join("\n");
        assert!(
            text.chars().all(|ch| ch.is_ascii()),
            "{tab:?} leaked non-ASCII:\n{text}"
        );
    }

    let mut graph = sample_data();
    graph.sub_tab = VaultSubTab::Graph;
    let lines = render_vault_lines(&graph, &theme(), &ascii_glyphs, 30, 110, "", 0);
    let text = texts(&lines).join("\n");
    assert!(text.contains("ops/other.md -> ops/intro.md"), "ascii arrow:\n{text}");

    let mut tree = sample_data();
    tree.sub_tab = VaultSubTab::Tree;
    let lines = render_vault_lines(&tree, &theme(), &ascii_glyphs, 30, 110, "", 0);
    let text = texts(&lines).join("\n");
    assert!(text.contains("|-- ops/intro.md"), "ascii tree:\n{text}");
}

#[test]
fn width_and_height_clipping() {
    for tab in VaultSubTab::ALL {
        let mut data = sample_data();
        data.sub_tab = tab;
        for (cols, rows) in [(24usize, 10usize), (10, 5), (200, 3)] {
            let lines =
                render_vault_lines(&data, &theme(), &glyphs(), rows, cols, "", 0);
            assert!(lines.len() <= rows, "{tab:?} rows: {}", lines.len());
            for line in texts(&lines) {
                assert!(
                    UnicodeWidthStr::width(line.as_str()) <= cols,
                    "{tab:?} line too wide ({cols}): {line:?}"
                );
            }
        }
    }
    // Zero bounds produce no lines.
    let data = sample_data();
    assert!(render_vault_lines(&data, &theme(), &glyphs(), 0, 80, "", 0).is_empty());
    assert!(render_vault_lines(&data, &theme(), &glyphs(), 10, 0, "", 0).is_empty());
}

#[test]
fn tab_bar_windows_to_keep_active_tab_visible_at_narrow_widths() {
    let mut data = sample_data();
    data.sub_tab = VaultSubTab::Search;
    let lines = render(&data, 24, 10, "");
    assert!(!lines.is_empty());
    assert!(lines[0].contains("Search"), "active tab clipped away: {:?}", lines[0]);
    assert!(UnicodeWidthStr::width(lines[0].as_str()) <= 24, "{:?}", lines[0]);
}

#[test]
fn selection_marker_and_focus_style_follow_move_selection() {
    let mut data = sample_data();
    data.move_selection(1);
    let lines = render_vault_lines(&data, &theme(), &glyphs(), 20, 110, "", 0);
    let row = lines
        .iter()
        .find(|line| {
            line.spans
                .iter()
                .any(|span| span.content.contains("src_research"))
        })
        .expect("research row");
    let row_text: String = row
        .spans
        .iter()
        .map(|span| span.content.clone().into_owned())
        .collect();
    assert!(row_text.starts_with("> src_research"), "{row_text}");
    assert!(row.spans.iter().any(|span| span.style == theme().focus_style()));

    // The sub-tab bar highlights the active tab with the focus style.
    let bar = &lines[0];
    assert!(bar.spans.iter().any(|span| {
        span.content.contains("Sources") && span.style == theme().focus_style()
    }));
}

#[test]
fn no_color_theme_never_sets_a_foreground_color() {
    let no_color = Theme::new(ThemeId::Dark, ColorMode::NoColor);
    for tab in VaultSubTab::ALL {
        let mut data = sample_data();
        data.sub_tab = tab;
        let lines = render_vault_lines(&data, &no_color, &glyphs(), 30, 110, "ops", 0);
        for line in &lines {
            for span in &line.spans {
                assert_eq!(
                    span.style.fg,
                    Some(Color::Reset),
                    "{tab:?} span must be colorless in NoColor mode: {span:?}"
                );
                if let Some(bg) = span.style.bg {
                    assert_eq!(bg, Color::Reset, "{tab:?} bg must be Reset: {span:?}");
                }
            }
        }
    }
}

#[test]
fn reduced_motion_uses_static_spinner() {
    let mut data = sample_data();
    data.loading = true;
    let still = GlyphSet::new(true, true);
    let lines = render_vault_lines(&data, &theme(), &still, 10, 90, "", 7);
    let text = texts(&lines).join("\n");
    assert!(text.contains("~ Loading vault"), "{text}");
}
