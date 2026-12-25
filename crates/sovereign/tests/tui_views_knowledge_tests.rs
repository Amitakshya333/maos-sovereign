//! Tests for Phase 4 Knowledge & Code TUI view renderers.

use ratatui::style::Color;
use ratatui::text::Line;
use sovereign::tui::shell::theme::{ColorMode, GlyphSet, Theme, ThemeId};
use sovereign::tui::shell::views::knowledge::{
    render_artifacts_lines, render_chat_lines, render_code_lines, render_evidence_lines,
    render_knowledge_lines, render_library_lines, ArtifactRow, ChatMessageRow, ChatSessionRow,
    CodeFileRow, CodeSessionRow, EvidenceRow, KbHitRow, KnowledgeViewData, LibraryFileRow,
};
use unicode_width::UnicodeWidthStr;

fn lines_text(lines: &[Line<'static>]) -> String {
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

fn populated_data() -> KnowledgeViewData {
    KnowledgeViewData {
        chat_sessions: vec![
            ChatSessionRow {
                id: "cs-1".to_owned(),
                title: "Architecture Q&A".to_owned(),
                bot_id: "analyst".to_owned(),
                message_count: 12,
                pinned: true,
            },
            ChatSessionRow {
                id: "cs-2".to_owned(),
                title: "Release Notes".to_owned(),
                bot_id: "writer".to_owned(),
                message_count: 4,
                pinned: false,
            },
        ],
        chat_messages: vec![
            ChatMessageRow {
                role: "user".to_owned(),
                text: "Summarize the audit chain.".to_owned(),
            },
            ChatMessageRow {
                role: "assistant".to_owned(),
                text: "Line one\nLine two".to_owned(),
            },
        ],
        chat_selected: 0,
        code_sessions: vec![CodeSessionRow {
            session_id: "code-1".to_owned(),
            repo_root: "/workspace/demo".to_owned(),
            git_branch: Some("feat/cli-tui".to_owned()),
            active: true,
        }],
        code_files: vec![
            CodeFileRow {
                path: "src".to_owned(),
                size_label: None,
                is_dir: true,
            },
            CodeFileRow {
                path: "src/main.rs".to_owned(),
                size_label: Some("1.2 KB".to_owned()),
                is_dir: false,
            },
        ],
        code_preview_path: Some("src/main.rs".to_owned()),
        code_preview_lines: vec!["fn main() {".to_owned(), "    println!(\"hi\");".to_owned(), "}".to_owned()],
        code_selected: 1,
        pty_note: None,
        kb_docs: 42,
        kb_chunks: 512,
        kb_mode: "hybrid".to_owned(),
        kb_hits: vec![
            KbHitRow {
                source: "docs/safety.md".to_owned(),
                score: 0.94,
                snippet: "HMAC chained audit log".to_owned(),
            },
            KbHitRow {
                source: "docs/mail.md".to_owned(),
                score: 0.71,
                snippet: "Strict approval gating".to_owned(),
            },
        ],
        kb_selected: 0,
        library_files: vec![
            LibraryFileRow {
                name: "report.pdf".to_owned(),
                path: "library/report.pdf".to_owned(),
                size_label: "2.4 MB".to_owned(),
                kind: "pdf".to_owned(),
                modified: "2026-12-20".to_owned(),
            },
            LibraryFileRow {
                name: "notes.md".to_owned(),
                path: "library/notes.md".to_owned(),
                size_label: "8 KB".to_owned(),
                kind: "md".to_owned(),
                modified: "2026-12-21".to_owned(),
            },
        ],
        library_selected: 1,
        evidence_items: vec![
            EvidenceRow {
                kind: "audit".to_owned(),
                ref_id: "ev-101".to_owned(),
                source: "daemon".to_owned(),
                summary: "Chain verified ok".to_owned(),
            },
            EvidenceRow {
                kind: "kb".to_owned(),
                ref_id: "ev-202".to_owned(),
                source: "docs/policy.md".to_owned(),
                summary: "Strict policy matched".to_owned(),
            },
        ],
        evidence_selected: 0,
        artifacts: vec![
            ArtifactRow {
                id: "art-1".to_owned(),
                name: "summary.xlsx".to_owned(),
                kind: "xlsx".to_owned(),
                size_label: "14 KB".to_owned(),
                sha256_short: "a1b2c3d4".to_owned(),
            },
            ArtifactRow {
                id: "art-2".to_owned(),
                name: "brief.txt".to_owned(),
                kind: "text".to_owned(),
                size_label: "1 KB".to_owned(),
                sha256_short: "e5f60718".to_owned(),
            },
        ],
        artifact_preview: Some("Preview line A\nPreview line B".to_owned()),
        artifacts_selected: 0,
        loading: false,
        error: None,
    }
}

#[test]
fn all_six_views_render_empty_loading_error_and_populated() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::TrueColor);
    let glyphs = GlyphSet::new(true, false);
    let reduced = GlyphSet::new(true, true);

    type Renderer = fn(&KnowledgeViewData, &Theme, &GlyphSet, usize, usize, &str, usize) -> Vec<Line<'static>>;
    let views: &[(&str, Renderer)] = &[
        ("chat", render_chat_lines),
        ("code", render_code_lines),
        ("knowledge", render_knowledge_lines),
        ("library", render_library_lines),
        ("evidence", render_evidence_lines),
        ("artifacts", render_artifacts_lines),
    ];

    for (name, render_fn) in views {
        // Empty
        let empty = render_fn(&KnowledgeViewData::default(), &theme, &glyphs, 30, 80, "", 0);
        let empty_text = lines_text(&empty);
        assert!(empty_text.contains("No "), "{name} empty={empty_text}");

        // Loading (animated & reduced motion)
        let mut loading_data = KnowledgeViewData::default();
        loading_data.loading = true;
        let loading = render_fn(&loading_data, &theme, &glyphs, 30, 80, "", 2);
        assert!(lines_text(&loading).contains("Loading"), "{name} loading");
        let loading_reduced = render_fn(&loading_data, &theme, &reduced, 30, 80, "", 2);
        assert!(lines_text(&loading_reduced).contains('~'), "{name} reduced motion");

        // Error
        let mut err_data = KnowledgeViewData::default();
        err_data.error = Some("boom\x1b[31mRED\x1b[0m".to_owned());
        let err = render_fn(&err_data, &theme, &glyphs, 30, 80, "", 0);
        let err_text = lines_text(&err);
        assert!(err_text.contains("Error: boomRED"), "{name} err={err_text}");
        assert!(!err_text.contains('\x1b'), "{name} ESC leaked");

        // Populated
        let pop = render_fn(&populated_data(), &theme, &glyphs, 40, 100, "", 0);
        assert!(!pop.is_empty(), "{name} populated should be non-empty");
    }

    // Spot-check view-specific details.
    let code_text = lines_text(&render_code_lines(&populated_data(), &theme, &glyphs, 40, 100, "", 0));
    assert!(code_text.contains("PTY: unavailable on Linux"), "code={code_text}");
    assert!(code_text.contains("   1 "), "missing line numbers: {code_text}");
    assert!(code_text.contains("   2 "), "missing line numbers: {code_text}");
    assert!(code_text.contains("src/main.rs"), "code={code_text}");

    let kb_text = lines_text(&render_knowledge_lines(&populated_data(), &theme, &glyphs, 40, 100, "", 0));
    assert!(kb_text.contains("mode=hybrid"));
    assert!(kb_text.contains("42 docs"));
    assert!(kb_text.contains("512 chunks"));
    assert!(kb_text.contains("0.94"));

    let art_text = lines_text(&render_artifacts_lines(&populated_data(), &theme, &glyphs, 40, 100, "", 0));
    assert!(art_text.contains("sha=a1b2c3d4"));
    assert!(art_text.contains("Preview line A"));
    assert!(art_text.contains("Preview line B"));
}

#[test]
fn filters_narrow_results_and_report_no_matches() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::TrueColor);
    let glyphs = GlyphSet::new(false, false);
    let data = populated_data();

    let chat = lines_text(&render_chat_lines(&data, &theme, &glyphs, 30, 80, "release", 0));
    assert!(chat.contains("Release Notes"));
    assert!(!chat.contains("Architecture Q&A"));

    let kb_hit = lines_text(&render_knowledge_lines(&data, &theme, &glyphs, 30, 80, "safety", 0));
    assert!(kb_hit.contains("docs/safety.md"));
    assert!(!kb_hit.contains("docs/mail.md"));

    let kb_miss = lines_text(&render_knowledge_lines(&data, &theme, &glyphs, 30, 80, "zzz-none", 0));
    assert!(kb_miss.contains("no knowledge hits match filter"));

    let lib = lines_text(&render_library_lines(&data, &theme, &glyphs, 30, 80, "notes", 0));
    assert!(lib.contains("notes.md"));
    assert!(!lib.contains("report.pdf"));

    let ev = lines_text(&render_evidence_lines(&data, &theme, &glyphs, 30, 80, "ev-202", 0));
    assert!(ev.contains("ev-202"));
    assert!(!ev.contains("ev-101"));

    let art = lines_text(&render_artifacts_lines(&data, &theme, &glyphs, 30, 80, "brief", 0));
    assert!(art.contains("brief.txt"));
    assert!(!art.contains("summary.xlsx"));
}

#[test]
fn sanitizes_csi_osc_c1_and_bidi_in_all_views() {
    let evil = "ok\x1b[31mRED\x1b[0m\x1b]0;spoof\x07\x1b]8;;https://evil.invalid\x07x\x1b]8;;\x07\u{009B}2J\u{202E}exe\u{061C}";
    let data = KnowledgeViewData {
        chat_sessions: vec![ChatSessionRow {
            id: evil.to_owned(),
            title: evil.to_owned(),
            bot_id: evil.to_owned(),
            message_count: 1,
            pinned: false,
        }],
        chat_messages: vec![ChatMessageRow {
            role: "assistant".to_owned(),
            text: evil.to_owned(),
        }],
        code_sessions: vec![CodeSessionRow {
            session_id: evil.to_owned(),
            repo_root: evil.to_owned(),
            git_branch: Some(evil.to_owned()),
            active: true,
        }],
        code_files: vec![CodeFileRow {
            path: evil.to_owned(),
            size_label: Some(evil.to_owned()),
            is_dir: false,
        }],
        code_preview_path: Some(evil.to_owned()),
        code_preview_lines: vec![evil.to_owned()],
        pty_note: Some(evil.to_owned()),
        kb_docs: 1,
        kb_chunks: 1,
        kb_mode: evil.to_owned(),
        kb_hits: vec![KbHitRow {
            source: evil.to_owned(),
            score: 0.5,
            snippet: evil.to_owned(),
        }],
        library_files: vec![LibraryFileRow {
            name: evil.to_owned(),
            path: evil.to_owned(),
            size_label: evil.to_owned(),
            kind: evil.to_owned(),
            modified: evil.to_owned(),
        }],
        evidence_items: vec![EvidenceRow {
            kind: evil.to_owned(),
            ref_id: evil.to_owned(),
            source: evil.to_owned(),
            summary: evil.to_owned(),
        }],
        artifacts: vec![ArtifactRow {
            id: evil.to_owned(),
            name: evil.to_owned(),
            kind: evil.to_owned(),
            size_label: evil.to_owned(),
            sha256_short: evil.to_owned(),
        }],
        artifact_preview: Some(evil.to_owned()),
        ..Default::default()
    };

    let theme = Theme::new(ThemeId::Dark, ColorMode::TrueColor);
    let glyphs = GlyphSet::new(false, true);
    for lines in [
        render_chat_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
        render_code_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
        render_knowledge_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
        render_library_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
        render_evidence_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
        render_artifacts_lines(&data, &theme, &glyphs, 30, 120, evil, 0),
    ] {
        let text = lines_text(&lines);
        assert!(!text.contains('\x1b'), "ESC leaked: {text:?}");
        assert!(!text.contains('\x07'), "BEL leaked: {text:?}");
        assert!(!text.contains('\u{009B}'), "C1 CSI leaked: {text:?}");
        assert!(!text.contains('\u{202E}'), "RLO leaked: {text:?}");
        assert!(!text.contains('\u{061C}'), "ALM leaked: {text:?}");
        assert!(!text.contains("spoof"), "OSC title leaked: {text:?}");
        assert!(!text.contains("evil.invalid"), "OSC URL leaked: {text:?}");
    }
}

#[test]
fn ascii_no_color_mode_and_width_row_clipping() {
    let theme = Theme::new(ThemeId::Dark, ColorMode::NoColor);
    let ascii = GlyphSet::new(false, true);
    let data = populated_data();

    for lines in [
        render_chat_lines(&data, &theme, &ascii, 20, 80, "", 0),
        render_code_lines(&data, &theme, &ascii, 20, 80, "", 0),
        render_knowledge_lines(&data, &theme, &ascii, 20, 80, "", 0),
        render_library_lines(&data, &theme, &ascii, 20, 80, "", 0),
        render_evidence_lines(&data, &theme, &ascii, 20, 80, "", 0),
        render_artifacts_lines(&data, &theme, &ascii, 20, 80, "", 0),
    ] {
        let text = lines_text(&lines);
        assert!(text.is_ascii(), "non-ASCII leaked: {text:?}");
        for line in &lines {
            for span in &line.spans {
                assert!(
                    matches!(span.style.fg, None | Some(Color::Reset)),
                    "unexpected fg color in NO_COLOR mode: {:?}",
                    span.style.fg
                );
            }
        }
    }

    // Wide CJK text must clip cleanly to max_cols display width and max_rows.
    let wide_data = KnowledgeViewData {
        kb_docs: 1,
        kb_chunks: 1,
        kb_mode: "hybrid".to_owned(),
        kb_hits: vec![KbHitRow {
            source: "日本語ドキュメント名前テスト.md".to_owned(),
            score: 0.99,
            snippet: "これはとても長い日本語のスニペットです。".to_owned(),
        }],
        ..Default::default()
    };
    let clipped = render_knowledge_lines(&wide_data, &theme, &ascii, 4, 15, "", 0);
    assert!(clipped.len() <= 4);
    for line in &clipped {
        let s: String = line.spans.iter().map(|sp| sp.content.as_ref()).collect();
        assert!(UnicodeWidthStr::width(s.as_str()) <= 15, "overflowed: {s:?}");
    }

    // Zero bounds return empty.
    assert!(render_chat_lines(&data, &theme, &ascii, 0, 80, "", 0).is_empty());
    assert!(render_chat_lines(&data, &theme, &ascii, 20, 0, "", 0).is_empty());
}
