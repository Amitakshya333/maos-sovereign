//! Phase 4 Knowledge & Code view renderers: Chat, Code, Knowledge, Library, Evidence, Artifacts.
//!
//! Pure, testable functions rendering Matte Workstation single-rule layouts with no
//! nested boxes. Every untrusted string is sanitized before display, clipped by terminal
//! display width (`unicode_width`), and safe under ASCII and `NO_COLOR` modes.

use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::tui::shell::theme::{GlyphSet, Theme};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

const DEFAULT_PTY_NOTE: &str = "PTY: unavailable on Linux (excluded per PLAN.md)";
const MAX_PREVIEW_LINES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatSessionRow {
    pub id: String,
    pub title: String,
    pub bot_id: String,
    pub message_count: usize,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatMessageRow {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodeSessionRow {
    pub session_id: String,
    pub repo_root: String,
    pub git_branch: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodeFileRow {
    pub path: String,
    pub size_label: Option<String>,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct KbHitRow {
    pub source: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryFileRow {
    pub name: String,
    pub path: String,
    pub size_label: String,
    pub kind: String,
    pub modified: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EvidenceRow {
    pub kind: String,
    pub ref_id: String,
    pub source: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArtifactRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub size_label: String,
    pub sha256_short: String,
}

#[derive(Debug, Clone, Default)]
pub struct KnowledgeViewData {
    // Chat
    pub chat_sessions: Vec<ChatSessionRow>,
    pub chat_messages: Vec<ChatMessageRow>,
    pub chat_selected: usize,
    // Code
    pub code_sessions: Vec<CodeSessionRow>,
    pub code_files: Vec<CodeFileRow>,
    pub code_preview_path: Option<String>,
    pub code_preview_lines: Vec<String>,
    pub code_selected: usize,
    pub pty_note: Option<String>,
    // Knowledge
    pub kb_docs: u64,
    pub kb_chunks: u64,
    pub kb_mode: String,
    pub kb_hits: Vec<KbHitRow>,
    pub kb_selected: usize,
    // Library
    pub library_files: Vec<LibraryFileRow>,
    pub library_selected: usize,
    // Evidence
    pub evidence_items: Vec<EvidenceRow>,
    pub evidence_selected: usize,
    // Artifacts
    pub artifacts: Vec<ArtifactRow>,
    pub artifact_preview: Option<String>,
    pub artifacts_selected: usize,
    // Shared state
    pub loading: bool,
    pub error: Option<String>,
}

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw)
}

fn clean_multiline(raw: &str) -> Vec<String> {
    sanitize_multiline_text(raw)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn rule_line(theme: &Theme, glyphs: &GlyphSet, max_cols: usize) -> Line<'static> {
    let width = max_cols.max(1);
    Line::from(Span::styled(
        glyphs.h_rule.repeat(width),
        theme.rule_style(),
    ))
}

fn clip_line_to_cols(line: Line<'static>, max_cols: usize) -> Line<'static> {
    if max_cols == 0 {
        return Line::from("");
    }
    let mut used = 0usize;
    let mut out_spans: Vec<Span<'static>> = Vec::new();
    for span in line.spans {
        if used >= max_cols {
            break;
        }
        let mut buf = String::new();
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_cols {
                break;
            }
            buf.push(ch);
            used += w;
        }
        if !buf.is_empty() {
            out_spans.push(Span::styled(buf, span.style));
        }
    }
    Line::from(out_spans)
}

fn finalize_lines(lines: Vec<Line<'static>>, max_rows: usize, max_cols: usize) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    lines
        .into_iter()
        .take(max_rows)
        .map(|line| clip_line_to_cols(line, max_cols))
        .collect()
}

fn filter_needle(filter: &str) -> String {
    clean(filter).trim().to_ascii_lowercase()
}

fn matches_any(needle: &str, fields: &[&str]) -> bool {
    if needle.is_empty() {
        return true;
    }
    fields
        .iter()
        .any(|f| clean(f).to_ascii_lowercase().contains(needle))
}

fn push_header(
    lines: &mut Vec<Line<'static>>,
    title: &str,
    meta: Option<String>,
    filter_text: &str,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_cols: usize,
) {
    let mut spans = vec![Span::styled(title.to_owned(), theme.accent_style())];
    if let Some(m) = meta {
        spans.push(Span::styled(format!("  {m}"), theme.secondary_style()));
    }
    lines.push(Line::from(spans));
    if !filter_text.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("filter: ".to_owned(), theme.muted_style()),
            Span::styled(clean(filter_text), theme.info_style()),
        ]));
    }
    lines.push(rule_line(theme, glyphs, max_cols));
}

fn push_status_state(
    lines: &mut Vec<Line<'static>>,
    view_name: &str,
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    tick: usize,
) -> bool {
    if data.loading {
        let spinner = glyphs.running_frame(tick);
        lines.push(Line::from(Span::styled(
            format!("{spinner} Loading {view_name}..."),
            theme.accent_style(),
        )));
        return true;
    }
    if let Some(ref err) = data.error {
        lines.push(Line::from(Span::styled(
            format!("{} Error: {}", glyphs.failed, clean(err)),
            theme.danger_style(),
        )));
        return true;
    }
    false
}

/// Render Chat sessions and active conversation transcript lines.
pub fn render_chat_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let meta = format!(
        "{} sessions  {} msgs",
        data.chat_sessions.len(),
        data.chat_messages.len()
    );
    push_header(&mut lines, "Chat", Some(meta), filter.trim(), theme, glyphs, max_cols);
    if push_status_state(&mut lines, "chat", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }
    if data.chat_sessions.is_empty() && data.chat_messages.is_empty() {
        lines.push(Line::from(Span::styled(
            "No chat sessions yet.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched_sessions: Vec<(usize, &ChatSessionRow)> = data
        .chat_sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| matches_any(&needle, &[&s.id, &s.title, &s.bot_id]))
        .collect();

    if matched_sessions.is_empty() && !data.chat_sessions.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no chat sessions match filter)".to_owned(),
            theme.muted_style(),
        )));
    } else {
        for (idx, session) in &matched_sessions {
            let selected = *idx == data.chat_selected;
            let marker = if selected { glyphs.active } else { " " };
            let pin = if session.pinned { "[pin] " } else { "" };
            let text = format!(
                "{marker} {pin}{}  ({})  {} msgs",
                clean(&session.title),
                clean(&session.bot_id),
                session.message_count
            );
            let style = if selected {
                theme.focus_style()
            } else {
                theme.secondary_style()
            };
            lines.push(Line::from(Span::styled(text, style)));
        }
    }

    let matched_messages: Vec<&ChatMessageRow> = data
        .chat_messages
        .iter()
        .filter(|m| matches_any(&needle, &[&m.role, &m.text]))
        .collect();

    if !matched_messages.is_empty() {
        lines.push(rule_line(theme, glyphs, max_cols));
        lines.push(Line::from(Span::styled(
            "Transcript".to_owned(),
            theme.secondary_style(),
        )));
        for msg in matched_messages {
            let role = clean(&msg.role);
            let role_style = match role.to_ascii_lowercase().as_str() {
                "user" => theme.accent_style(),
                "assistant" => theme.info_style(),
                "system" => theme.warning_style(),
                _ => theme.muted_style(),
            };
            let msg_lines = clean_multiline(&msg.text);
            if let Some((first, rest)) = msg_lines.split_first() {
                lines.push(Line::from(vec![
                    Span::styled(format!("{role}: "), role_style),
                    Span::styled(first.clone(), theme.base_style()),
                ]));
                for cont in rest {
                    lines.push(Line::from(Span::styled(
                        format!("  {cont}"),
                        theme.secondary_style(),
                    )));
                }
            } else {
                lines.push(Line::from(Span::styled(format!("{role}:"), role_style)));
            }
        }
    } else if !needle.is_empty() && matched_sessions.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no chat messages match filter)".to_owned(),
            theme.muted_style(),
        )));
    }

    finalize_lines(lines, max_rows, max_cols)
}

/// Render Code workspace sessions, files, line-numbered preview, and PTY exclusion note.
pub fn render_code_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let meta = format!(
        "{} sessions  {} files",
        data.code_sessions.len(),
        data.code_files.len()
    );
    push_header(&mut lines, "Code", Some(meta), filter.trim(), theme, glyphs, max_cols);
    let pty_text = data
        .pty_note
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PTY_NOTE.to_owned());
    lines.push(Line::from(Span::styled(pty_text, theme.muted_style())));

    if push_status_state(&mut lines, "code workspace", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }

    if data.code_sessions.is_empty()
        && data.code_files.is_empty()
        && data.code_preview_lines.is_empty()
    {
        lines.push(Line::from(Span::styled(
            "No code sessions or workspace files loaded.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched_sessions: Vec<&CodeSessionRow> = data
        .code_sessions
        .iter()
        .filter(|s| {
            let branch = s.git_branch.as_deref().unwrap_or("");
            matches_any(&needle, &[&s.session_id, &s.repo_root, branch])
        })
        .collect();
    for session in matched_sessions {
        let state_tag = if session.active { "[active]" } else { "[idle]" };
        let branch = session
            .git_branch
            .as_deref()
            .map(clean)
            .filter(|s| !s.is_empty())
            .map(|b| format!(" ({b})"))
            .unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} ", clean(&session.session_id)),
                theme.accent_style(),
            ),
            Span::styled(
                format!("{state_tag}{branch} "),
                if session.active {
                    theme.success_style()
                } else {
                    theme.muted_style()
                },
            ),
            Span::styled(clean(&session.repo_root), theme.secondary_style()),
        ]));
    }

    let matched_files: Vec<(usize, &CodeFileRow)> = data
        .code_files
        .iter()
        .enumerate()
        .filter(|(_, f)| matches_any(&needle, &[&f.path, f.size_label.as_deref().unwrap_or("")]))
        .collect();

    if !data.code_files.is_empty() {
        lines.push(rule_line(theme, glyphs, max_cols));
        if matched_files.is_empty() {
            lines.push(Line::from(Span::styled(
                "(no files match filter)".to_owned(),
                theme.muted_style(),
            )));
        } else {
            for (idx, file) in matched_files {
                let selected = idx == data.code_selected;
                let marker = if selected { glyphs.active } else { " " };
                let suffix = if file.is_dir { "/" } else { "" };
                let size = file
                    .size_label
                    .as_deref()
                    .map(clean)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("  ({s})"))
                    .unwrap_or_default();
                let line_text = format!("{marker} {}{suffix}{size}", clean(&file.path));
                let style = if selected {
                    theme.focus_style()
                } else if file.is_dir {
                    theme.info_style()
                } else {
                    theme.secondary_style()
                };
                lines.push(Line::from(Span::styled(line_text, style)));
            }
        }
    }

    if let Some(ref preview_path) = data.code_preview_path {
        lines.push(rule_line(theme, glyphs, max_cols));
        lines.push(Line::from(vec![
            Span::styled("Preview: ".to_owned(), theme.muted_style()),
            Span::styled(clean(preview_path), theme.accent_style()),
        ]));
        if data.code_preview_lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "(empty file)".to_owned(),
                theme.muted_style(),
            )));
        } else {
            for (idx, raw_line) in data.code_preview_lines.iter().enumerate() {
                let ln = format!("{:>4} {} ", idx + 1, glyphs.v_rule);
                lines.push(Line::from(vec![
                    Span::styled(ln, theme.muted_style()),
                    Span::styled(clean(raw_line), theme.base_style()),
                ]));
            }
        }
    } else if !data.code_preview_lines.is_empty() {
        lines.push(rule_line(theme, glyphs, max_cols));
        for (idx, raw_line) in data.code_preview_lines.iter().enumerate() {
            let ln = format!("{:>4} {} ", idx + 1, glyphs.v_rule);
            lines.push(Line::from(vec![
                Span::styled(ln, theme.muted_style()),
                Span::styled(clean(raw_line), theme.base_style()),
            ]));
        }
    }

    finalize_lines(lines, max_rows, max_cols)
}

/// Render Knowledge base metrics and search hits.
pub fn render_knowledge_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let mode_label = {
        let m = clean(&data.kb_mode);
        if m.trim().is_empty() {
            "unknown".to_owned()
        } else {
            m
        }
    };
    let meta = format!(
        "mode={mode_label}  {} docs  {} chunks",
        data.kb_docs, data.kb_chunks
    );
    push_header(
        &mut lines,
        "Knowledge",
        Some(meta),
        filter.trim(),
        theme,
        glyphs,
        max_cols,
    );
    if push_status_state(&mut lines, "knowledge base", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }
    if data.kb_hits.is_empty() {
        lines.push(Line::from(Span::styled(
            "No knowledge search hits.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched: Vec<(usize, &KbHitRow)> = data
        .kb_hits
        .iter()
        .enumerate()
        .filter(|(_, h)| matches_any(&needle, &[&h.source, &h.snippet]))
        .collect();
    if matched.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no knowledge hits match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    for (idx, hit) in matched {
        let selected = idx == data.kb_selected;
        let marker = if selected { glyphs.active } else { " " };
        let header = format!(
            "{marker} [{:.2}] {}",
            hit.score,
            clean(&hit.source)
        );
        lines.push(Line::from(Span::styled(
            header,
            if selected {
                theme.focus_style()
            } else {
                theme.accent_style()
            },
        )));
        let snippet = clean(&hit.snippet);
        if !snippet.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("    {snippet}"),
                theme.secondary_style(),
            )));
        }
    }

    finalize_lines(lines, max_rows, max_cols)
}

/// Render Library file listings.
pub fn render_library_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let meta = format!("{} files", data.library_files.len());
    push_header(
        &mut lines,
        "Library",
        Some(meta),
        filter.trim(),
        theme,
        glyphs,
        max_cols,
    );
    if push_status_state(&mut lines, "library", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }
    if data.library_files.is_empty() {
        lines.push(Line::from(Span::styled(
            "No library files indexed.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched: Vec<(usize, &LibraryFileRow)> = data
        .library_files
        .iter()
        .enumerate()
        .filter(|(_, f)| matches_any(&needle, &[&f.name, &f.path, &f.kind, &f.modified]))
        .collect();
    if matched.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no library files match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    for (idx, file) in matched {
        let selected = idx == data.library_selected;
        let marker = if selected { glyphs.active } else { " " };
        let row = format!(
            "{marker} {} [{}] {}  {}",
            clean(&file.name),
            clean(&file.kind),
            clean(&file.size_label),
            clean(&file.modified)
        );
        lines.push(Line::from(Span::styled(
            row,
            if selected {
                theme.focus_style()
            } else {
                theme.base_style()
            },
        )));
        let path_text = clean(&file.path);
        if !path_text.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("    {path_text}"),
                theme.muted_style(),
            )));
        }
    }

    finalize_lines(lines, max_rows, max_cols)
}

/// Render Evidence workbench entries.
pub fn render_evidence_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let meta = format!("{} items", data.evidence_items.len());
    push_header(
        &mut lines,
        "Evidence",
        Some(meta),
        filter.trim(),
        theme,
        glyphs,
        max_cols,
    );
    if push_status_state(&mut lines, "evidence", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }
    if data.evidence_items.is_empty() {
        lines.push(Line::from(Span::styled(
            "No evidence items recorded.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched: Vec<(usize, &EvidenceRow)> = data
        .evidence_items
        .iter()
        .enumerate()
        .filter(|(_, e)| matches_any(&needle, &[&e.kind, &e.ref_id, &e.source, &e.summary]))
        .collect();
    if matched.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no evidence items match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    for (idx, item) in matched {
        let selected = idx == data.evidence_selected;
        let marker = if selected { glyphs.active } else { " " };
        let header = format!(
            "{marker} [{}] {}  {}",
            clean(&item.kind),
            clean(&item.ref_id),
            clean(&item.source)
        );
        lines.push(Line::from(Span::styled(
            header,
            if selected {
                theme.focus_style()
            } else {
                theme.info_style()
            },
        )));
        let summary = clean(&item.summary);
        if !summary.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("    {summary}"),
                theme.secondary_style(),
            )));
        }
    }

    finalize_lines(lines, max_rows, max_cols)
}

/// Render Artifacts store listings and optional bounded text preview.
pub fn render_artifacts_lines(
    data: &KnowledgeViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_rows: usize,
    max_cols: usize,
    filter: &str,
    tick: usize,
) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    let needle = filter_needle(filter);
    let mut lines = Vec::new();
    let meta = format!("{} artifacts", data.artifacts.len());
    push_header(
        &mut lines,
        "Artifacts",
        Some(meta),
        filter.trim(),
        theme,
        glyphs,
        max_cols,
    );
    if push_status_state(&mut lines, "artifacts", data, theme, glyphs, tick) {
        return finalize_lines(lines, max_rows, max_cols);
    }
    if data.artifacts.is_empty() {
        lines.push(Line::from(Span::styled(
            "No artifacts stored.".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matched: Vec<(usize, &ArtifactRow)> = data
        .artifacts
        .iter()
        .enumerate()
        .filter(|(_, a)| matches_any(&needle, &[&a.id, &a.name, &a.kind, &a.sha256_short]))
        .collect();
    if matched.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no artifacts match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    for (idx, art) in matched {
        let selected = idx == data.artifacts_selected;
        let marker = if selected { glyphs.active } else { " " };
        let row = format!(
            "{marker} {} [{}] {}  sha={}  id={}",
            clean(&art.name),
            clean(&art.kind),
            clean(&art.size_label),
            clean(&art.sha256_short),
            clean(&art.id)
        );
        lines.push(Line::from(Span::styled(
            row,
            if selected {
                theme.focus_style()
            } else {
                theme.base_style()
            },
        )));
    }

    if let Some(ref preview) = data.artifact_preview {
        lines.push(rule_line(theme, glyphs, max_cols));
        lines.push(Line::from(Span::styled(
            "Preview".to_owned(),
            theme.accent_style(),
        )));
        for line_text in clean_multiline(preview).into_iter().take(MAX_PREVIEW_LINES) {
            lines.push(Line::from(Span::styled(line_text, theme.secondary_style())));
        }
    }

    finalize_lines(lines, max_rows, max_cols)
}
