//! Workspace views (Inbox, Mail, Routines, Contacts, Memory) for the
//! Mission Control shell.
//!
//! Pure, testable state plus `Line` renderers in the Matte Workstation
//! style: accent headings, muted details, a single selection marker, and
//! no nested bordered boxes. Every daemon-supplied string is sanitized
//! before it reaches a span, and all output is clipped to the caller
//! supplied row/column budget.

use super::super::theme::{GlyphSet, Theme};
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// One Inbox row. `is_strict` marks strict / email-send items, which the
/// renderer flags with `[strict: /send]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InboxItemRow {
    pub id: String,
    pub tab: String,
    pub title: String,
    pub summary: String,
    pub is_strict: bool,
    pub source: String,
    pub created_at: String,
}

/// One Mail message row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailMessageRow {
    pub id: String,
    pub folder: String,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub unread: bool,
    pub snippet: String,
}

/// One Routine row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutineRow {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub schedule: String,
    pub enabled: bool,
    pub next_run_at: Option<String>,
    pub last_status: Option<String>,
}

/// One Contact row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactRow {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub aliases: String,
    pub source: String,
}

/// One Memory entry row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryEntryRow {
    pub id: i64,
    pub kind: String,
    pub key: String,
    pub value: String,
    pub target: String,
    pub inclusion: String,
    pub updated_at: String,
}

/// Pure view state for the five workspace views. Selection indices refer
/// to positions in the corresponding unfiltered vectors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceViewData {
    pub inbox_needs_you: usize,
    pub inbox_fyi: usize,
    pub inbox_done: usize,
    pub inbox_items: Vec<InboxItemRow>,
    pub brief_date: Option<String>,
    pub brief_summary: Option<String>,
    pub inbox_selected: usize,
    pub mail_messages: Vec<MailMessageRow>,
    pub mail_accounts: usize,
    pub mail_peers: usize,
    pub mail_preview_body: Option<String>,
    pub mail_selected: usize,
    pub routines: Vec<RoutineRow>,
    pub routines_selected: usize,
    pub contacts: Vec<ContactRow>,
    pub contacts_selected: usize,
    pub memory_entries: Vec<MemoryEntryRow>,
    pub memory_journal_count: usize,
    pub memory_selected: usize,
    pub loading: bool,
    pub error: Option<String>,
}

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw)
}

fn clean_lines(raw: &str) -> Vec<String> {
    sanitize_multiline_text(raw)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn clean_opt(raw: Option<&String>) -> String {
    raw.map(|text| clean(text)).unwrap_or_default()
}

fn clip_text(text: &str, max_cols: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > max_cols {
            break;
        }
        out.push(ch);
        used += width;
    }
    out
}

fn clip_line(line: Line<'static>, max_cols: usize) -> Line<'static> {
    let mut remaining = max_cols;
    let mut spans: Vec<Span<'static>> = Vec::new();
    for span in line.spans {
        if remaining == 0 {
            break;
        }
        let width = UnicodeWidthStr::width(span.content.as_ref());
        if width <= remaining {
            remaining -= width;
            spans.push(span);
        } else {
            let clipped = clip_text(span.content.as_ref(), remaining);
            if !clipped.is_empty() {
                spans.push(Span::styled(clipped, span.style));
            }
            break;
        }
    }
    Line::from(spans)
}

fn finish_lines(lines: Vec<Line<'static>>, max_rows: usize, max_cols: usize) -> Vec<Line<'static>> {
    if max_rows == 0 || max_cols == 0 {
        return Vec::new();
    }
    lines
        .into_iter()
        .take(max_rows)
        .map(|line| clip_line(line, max_cols))
        .collect()
}

fn separator(glyphs: &GlyphSet) -> &'static str {
    if glyphs.unicode {
        " \u{00B7} "
    } else {
        " | "
    }
}

fn kv_line(theme: &Theme, label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<14}"), theme.secondary_style()),
        Span::raw(value),
    ])
}

fn header_line(theme: &Theme, title: &str, suffix: String) -> Line<'static> {
    let mut spans = vec![Span::styled(title.to_owned(), theme.accent_style())];
    if !suffix.is_empty() {
        spans.push(Span::styled(suffix, theme.secondary_style()));
    }
    Line::from(spans)
}

fn counts_suffix(parts: Vec<String>) -> String {
    let visible: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    if visible.is_empty() {
        String::new()
    } else {
        format!(" ({})", visible.join(" "))
    }
}

fn filter_needle(filter: &str) -> String {
    clean(filter).trim().to_ascii_lowercase()
}

fn matches_filter(needle: &str, fields: &[String]) -> bool {
    needle.is_empty()
        || fields
            .iter()
            .any(|field| field.to_ascii_lowercase().contains(needle))
}

fn push_status_lines(
    lines: &mut Vec<Line<'static>>,
    data: &WorkspaceViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    filter: &str,
    tick: usize,
) {
    if let Some(error) = data.error.as_deref() {
        let cleaned = sanitize_multiline_text(error);
        if !cleaned.trim().is_empty() {
            for (index, error_line) in cleaned.lines().enumerate() {
                let text = if index == 0 {
                    format!("error: {error_line}")
                } else {
                    error_line.to_owned()
                };
                lines.push(Line::from(Span::styled(text, theme.danger_style())));
            }
        }
    }
    if data.loading {
        lines.push(Line::from(Span::styled(
            format!("{} Loading...", glyphs.running_frame(tick)),
            theme.accent_style(),
        )));
    }
    let cleaned_filter = clean(filter);
    if !cleaned_filter.trim().is_empty() {
        lines.push(kv_line(theme, "filter", cleaned_filter));
    }
}

fn marker_span(selected: bool, theme: &Theme, glyphs: &GlyphSet) -> Span<'static> {
    let marker = if selected {
        glyphs.active.to_owned()
    } else {
        " ".to_owned()
    };
    let style = if selected {
        theme.focus_style()
    } else {
        theme.secondary_style()
    };
    Span::styled(format!("{marker} "), style)
}

fn row_style(selected: bool, theme: &Theme) -> ratatui::style::Style {
    if selected {
        theme.focus_style()
    } else {
        theme.secondary_style()
    }
}

fn join_parts(parts: &[String], sep: &str) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(sep)
}

fn push_detail(
    lines: &mut Vec<Line<'static>>,
    theme: &Theme,
    parts: &[String],
    sep: &str,
    max_rows: usize,
) {
    let text = join_parts(parts, sep);
    if !text.is_empty() && (max_rows == 0 || lines.len() < max_rows) {
        lines.push(Line::from(Span::styled(
            format!("  {text}"),
            theme.muted_style(),
        )));
    }
}

fn push_multiline_detail(
    lines: &mut Vec<Line<'static>>,
    theme: &Theme,
    text_lines: &[String],
    max_rows: usize,
) {
    for text_line in text_lines {
        if max_rows > 0 && lines.len() >= max_rows {
            break;
        }
        lines.push(Line::from(Span::styled(
            format!("  {text_line}"),
            theme.muted_style(),
        )));
    }
}

/// Render the Inbox view: tab counts, sanitized items with a
/// `[strict: /send]` marker on strict items, and the daily brief below.
pub fn render_inbox_lines(
    data: &WorkspaceViewData,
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
    let sep = separator(glyphs);
    let needle = filter_needle(filter);

    let mut count_parts = Vec::new();
    if data.inbox_needs_you > 0 {
        count_parts.push(format!("needs_you {}", data.inbox_needs_you));
    }
    if data.inbox_fyi > 0 {
        count_parts.push(format!("fyi {}", data.inbox_fyi));
    }
    if data.inbox_done > 0 {
        count_parts.push(format!("done {}", data.inbox_done));
    }
    let suffix = if count_parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", count_parts.join(sep))
    };

    let mut lines = vec![header_line(theme, "Inbox", suffix)];
    push_status_lines(&mut lines, data, theme, glyphs, filter, tick);

    let mut matched_any = false;
    for (index, item) in data.inbox_items.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        let id = clean(&item.id);
        let tab = clean(&item.tab);
        let title = clean(&item.title);
        let source = clean(&item.source);
        let created_at = clean(&item.created_at);
        let search_fields = vec![
            id.clone(),
            tab.clone(),
            title.clone(),
            clean(&item.summary),
            source.clone(),
            created_at.clone(),
            if item.is_strict {
                "strict email_send /send".to_owned()
            } else {
                String::new()
            },
        ];
        if !matches_filter(&needle, &search_fields) {
            continue;
        }
        matched_any = true;
        let selected = index == data.inbox_selected;
        let style = row_style(selected, theme);
        let mut spans = vec![marker_span(selected, theme, glyphs)];
        if !id.is_empty() {
            spans.push(Span::styled(id, theme.muted_style()));
            spans.push(Span::raw(" "));
        }
        if !tab.is_empty() {
            spans.push(Span::styled(format!("[{tab}]"), theme.muted_style()));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(title, style));
        if item.is_strict {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                "[strict: /send]".to_owned(),
                theme.warning_style(),
            ));
        }
        lines.push(Line::from(spans));

        push_multiline_detail(&mut lines, theme, &clean_lines(&item.summary), max_rows);
        let mut details = Vec::new();
        if !source.is_empty() {
            details.push(format!("source {source}"));
        }
        if !created_at.is_empty() {
            details.push(format!("created {created_at}"));
        }
        push_detail(&mut lines, theme, &details, sep, max_rows);
    }

    if !matched_any {
        if needle.is_empty() {
            lines.push(Line::from(Span::styled(
                "No inbox items.".to_owned(),
                theme.muted_style(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "(no inbox items match filter)".to_owned(),
                theme.muted_style(),
            )));
        }
    }

    // Daily brief below the list (no nested box, just a heading rule gap).
    let brief_date = data
        .brief_date
        .as_deref()
        .map(clean)
        .filter(|text| !text.trim().is_empty());
    let brief_lines: Vec<String> = data
        .brief_summary
        .as_deref()
        .map(clean_lines)
        .unwrap_or_default();
    let has_brief = brief_date.is_some() || brief_lines.iter().any(|line| !line.trim().is_empty());
    if has_brief && lines.len() < max_rows {
        lines.push(Line::from(""));
        let title = match &brief_date {
            Some(date) => format!("Brief {date}"),
            None => "Brief".to_owned(),
        };
        lines.push(header_line(theme, &title, String::new()));
        for brief_line in &brief_lines {
            if lines.len() >= max_rows {
                break;
            }
            lines.push(Line::from(Span::styled(
                brief_line.clone(),
                theme.secondary_style(),
            )));
        }
    }

    finish_lines(lines, max_rows, max_cols)
}

/// Render the Mail view: unread markers, sanitized rows, and the selected
/// message preview body below the list.
pub fn render_mail_lines(
    data: &WorkspaceViewData,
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
    let sep = separator(glyphs);
    let needle = filter_needle(filter);

    let mut count_parts = Vec::new();
    if !data.mail_messages.is_empty() {
        count_parts.push(format!("{} messages", data.mail_messages.len()));
    }
    if data.mail_accounts > 0 {
        count_parts.push(format!("{} accounts", data.mail_accounts));
    }
    if data.mail_peers > 0 {
        count_parts.push(format!("{} peers", data.mail_peers));
    }
    let suffix = counts_suffix(count_parts);

    let mut lines = vec![header_line(theme, "Mail", suffix)];
    push_status_lines(&mut lines, data, theme, glyphs, filter, tick);

    let mut matched_any = false;
    let mut selected_visible = data.mail_messages.is_empty();
    for (index, message) in data.mail_messages.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        let id = clean(&message.id);
        let folder = clean(&message.folder);
        let from = clean(&message.from);
        let subject = clean(&message.subject);
        let date = clean(&message.date);
        let snippet = clean(&message.snippet);
        let search_fields = vec![
            id.clone(),
            folder.clone(),
            from.clone(),
            subject.clone(),
            date.clone(),
            snippet.clone(),
            if message.unread {
                "unread".to_owned()
            } else {
                "read".to_owned()
            },
        ];
        if !matches_filter(&needle, &search_fields) {
            continue;
        }
        matched_any = true;
        let selected = index == data.mail_selected;
        if selected {
            selected_visible = true;
        }
        let style = row_style(selected, theme);
        let mut spans = vec![marker_span(selected, theme, glyphs)];
        if message.unread {
            spans.push(Span::styled(
                "[unread]".to_owned(),
                theme.accent_badge_style(),
            ));
            spans.push(Span::raw(" "));
        }
        if !id.is_empty() {
            spans.push(Span::styled(id, theme.muted_style()));
            spans.push(Span::raw(" "));
        }
        if !from.is_empty() {
            spans.push(Span::styled(from, style));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(subject, style));
        lines.push(Line::from(spans));

        let mut details = Vec::new();
        if !folder.is_empty() {
            details.push(folder);
        }
        if !date.is_empty() {
            details.push(date);
        }
        push_detail(&mut lines, theme, &details, sep, max_rows);
        if !snippet.trim().is_empty() {
            push_multiline_detail(&mut lines, theme, &clean_lines(&message.snippet), max_rows);
        }
    }

    if !matched_any {
        if needle.is_empty() {
            lines.push(Line::from(Span::styled(
                "No mail messages.".to_owned(),
                theme.muted_style(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "(no mail messages match filter)".to_owned(),
                theme.muted_style(),
            )));
        }
    }

    if selected_visible {
        if let Some(preview) = data.mail_preview_body.as_deref() {
            let preview_lines = clean_lines(preview);
            if preview_lines.iter().any(|line| !line.trim().is_empty()) && lines.len() < max_rows {
                lines.push(Line::from(""));
                let selected_subject = data
                    .mail_messages
                    .get(data.mail_selected)
                    .map(|message| clean(&message.subject))
                    .filter(|subject| !subject.trim().is_empty());
                let title = match &selected_subject {
                    Some(subject) => format!("Preview: {subject}"),
                    None => "Preview".to_owned(),
                };
                lines.push(header_line(theme, &title, String::new()));
                for preview_line in preview_lines {
                    if lines.len() >= max_rows {
                        break;
                    }
                    lines.push(Line::from(Span::styled(
                        preview_line,
                        theme.secondary_style(),
                    )));
                }
            }
        }
    }

    finish_lines(lines, max_rows, max_cols)
}

/// Render the Routines view.
pub fn render_routines_lines(
    data: &WorkspaceViewData,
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
    let sep = separator(glyphs);
    let needle = filter_needle(filter);
    let suffix = if data.routines.is_empty() {
        String::new()
    } else {
        format!(" ({})", data.routines.len())
    };

    let mut lines = vec![header_line(theme, "Routines", suffix)];
    push_status_lines(&mut lines, data, theme, glyphs, filter, tick);

    let mut matched_any = false;
    for (index, routine) in data.routines.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        let id = clean(&routine.id);
        let bot_id = clean(&routine.bot_id);
        let title = clean(&routine.title);
        let schedule = clean(&routine.schedule);
        let next_run_at = clean_opt(routine.next_run_at.as_ref());
        let last_status = clean_opt(routine.last_status.as_ref());
        let state_word = if routine.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let search_fields = vec![
            id.clone(),
            bot_id.clone(),
            title.clone(),
            schedule.clone(),
            state_word.to_owned(),
            next_run_at.clone(),
            last_status.clone(),
        ];
        if !matches_filter(&needle, &search_fields) {
            continue;
        }
        matched_any = true;
        let selected = index == data.routines_selected;
        let style = row_style(selected, theme);
        let mut spans = vec![marker_span(selected, theme, glyphs)];
        let state_glyph = if routine.enabled {
            glyphs.done
        } else {
            glyphs.skipped
        };
        spans.push(Span::styled(
            state_glyph.to_owned(),
            if routine.enabled {
                theme.success_style()
            } else {
                theme.muted_style()
            },
        ));
        spans.push(Span::raw(" "));
        if !id.is_empty() {
            spans.push(Span::styled(id, theme.muted_style()));
            spans.push(Span::raw(" "));
        }
        if !bot_id.is_empty() {
            spans.push(Span::styled(bot_id, style));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(title, style));
        lines.push(Line::from(spans));

        let mut details = Vec::new();
        details.push(state_word.to_owned());
        if !schedule.is_empty() {
            details.push(format!("schedule {schedule}"));
        }
        if !next_run_at.is_empty() {
            details.push(format!("next {next_run_at}"));
        }
        if !last_status.is_empty() {
            details.push(format!("last {last_status}"));
        }
        push_detail(&mut lines, theme, &details, sep, max_rows);
    }

    if !matched_any {
        if needle.is_empty() {
            lines.push(Line::from(Span::styled(
                "No routines.".to_owned(),
                theme.muted_style(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "(no routines match filter)".to_owned(),
                theme.muted_style(),
            )));
        }
    }

    finish_lines(lines, max_rows, max_cols)
}

/// Render the Contacts view.
pub fn render_contacts_lines(
    data: &WorkspaceViewData,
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
    let sep = separator(glyphs);
    let needle = filter_needle(filter);
    let suffix = if data.contacts.is_empty() {
        String::new()
    } else {
        format!(" ({})", data.contacts.len())
    };

    let mut lines = vec![header_line(theme, "Contacts", suffix)];
    push_status_lines(&mut lines, data, theme, glyphs, filter, tick);

    let mut matched_any = false;
    for (index, contact) in data.contacts.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        let id = contact.id.to_string();
        let name = clean(&contact.name);
        let email = clean(&contact.email);
        let role = clean(&contact.role);
        let aliases = clean(&contact.aliases);
        let source = clean(&contact.source);
        let search_fields = vec![
            id.clone(),
            name.clone(),
            email.clone(),
            role.clone(),
            aliases.clone(),
            source.clone(),
        ];
        if !matches_filter(&needle, &search_fields) {
            continue;
        }
        matched_any = true;
        let selected = index == data.contacts_selected;
        let style = row_style(selected, theme);
        let mut spans = vec![
            marker_span(selected, theme, glyphs),
            Span::styled(id, theme.muted_style()),
        ];
        if !name.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(name, style));
        }
        if !email.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(email, style));
        }
        lines.push(Line::from(spans));

        let mut details = Vec::new();
        if !role.is_empty() {
            details.push(format!("role {role}"));
        }
        if !aliases.is_empty() {
            details.push(format!("aliases {aliases}"));
        }
        if !source.is_empty() {
            details.push(format!("source {source}"));
        }
        push_detail(&mut lines, theme, &details, sep, max_rows);
    }

    if !matched_any {
        if needle.is_empty() {
            lines.push(Line::from(Span::styled(
                "No contacts.".to_owned(),
                theme.muted_style(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "(no contacts match filter)".to_owned(),
                theme.muted_style(),
            )));
        }
    }

    finish_lines(lines, max_rows, max_cols)
}

/// Render the Memory view: entries with sanitized values and journal count.
pub fn render_memory_lines(
    data: &WorkspaceViewData,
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
    let sep = separator(glyphs);
    let needle = filter_needle(filter);

    let mut count_parts = Vec::new();
    if !data.memory_entries.is_empty() {
        count_parts.push(format!("{} entries", data.memory_entries.len()));
    }
    if data.memory_journal_count > 0 {
        count_parts.push(format!("{} journal", data.memory_journal_count));
    }
    let suffix = counts_suffix(count_parts);

    let mut lines = vec![header_line(theme, "Memory", suffix)];
    push_status_lines(&mut lines, data, theme, glyphs, filter, tick);

    let mut matched_any = false;
    for (index, entry) in data.memory_entries.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        let id = entry.id.to_string();
        let kind = clean(&entry.kind);
        let key = clean(&entry.key);
        let target = clean(&entry.target);
        let inclusion = clean(&entry.inclusion);
        let updated_at = clean(&entry.updated_at);
        let search_fields = vec![
            id.clone(),
            kind.clone(),
            key.clone(),
            clean(&entry.value),
            target.clone(),
            inclusion.clone(),
            updated_at.clone(),
        ];
        if !matches_filter(&needle, &search_fields) {
            continue;
        }
        matched_any = true;
        let selected = index == data.memory_selected;
        let style = row_style(selected, theme);
        let mut spans = vec![marker_span(selected, theme, glyphs)];
        if !kind.is_empty() {
            spans.push(Span::styled(kind, theme.muted_style()));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(id, theme.muted_style()));
        if !key.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(key, style));
        }
        lines.push(Line::from(spans));

        if !entry.value.trim().is_empty() {
            push_multiline_detail(&mut lines, theme, &clean_lines(&entry.value), max_rows);
        }
        let mut details = Vec::new();
        if !target.is_empty() {
            details.push(format!("target {target}"));
        }
        if !inclusion.is_empty() {
            details.push(format!("inclusion {inclusion}"));
        }
        if !updated_at.is_empty() {
            details.push(format!("updated {updated_at}"));
        }
        push_detail(&mut lines, theme, &details, sep, max_rows);
    }

    if !matched_any {
        if needle.is_empty() {
            lines.push(Line::from(Span::styled(
                "No memory entries.".to_owned(),
                theme.muted_style(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "(no memory entries match filter)".to_owned(),
                theme.muted_style(),
            )));
        }
    }

    finish_lines(lines, max_rows, max_cols)
}
