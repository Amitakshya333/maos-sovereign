//! Phase 4 Vault view: pure state plus a `Line`-based renderer for the
//! Company Vault and Onboarding Discovery surfaces.
//!
//! The renderer is intentionally free of terminal/daemon side effects: it
//! takes plain view data, a theme, and a glyph set, and returns styled
//! lines clipped to the requested width/height. Every untrusted string is
//! sanitized before it reaches a line, the sub-tab bar is a single line
//! with no boxes, and tree/graph connectors are ASCII-safe fallbacks.

use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::tui::shell::theme::{GlyphSet, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// ---------------------------------------------------------------------------
// Sub-tabs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VaultSubTab {
    #[default]
    Sources,
    Tree,
    Note,
    Backlinks,
    Tags,
    Graph,
    Calendar,
    Search,
}

impl VaultSubTab {
    pub const ALL: [VaultSubTab; 8] = [
        VaultSubTab::Sources,
        VaultSubTab::Tree,
        VaultSubTab::Note,
        VaultSubTab::Backlinks,
        VaultSubTab::Tags,
        VaultSubTab::Graph,
        VaultSubTab::Calendar,
        VaultSubTab::Search,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            VaultSubTab::Sources => "Sources",
            VaultSubTab::Tree => "Tree",
            VaultSubTab::Note => "Note",
            VaultSubTab::Backlinks => "Backlinks",
            VaultSubTab::Tags => "Tags",
            VaultSubTab::Graph => "Graph",
            VaultSubTab::Calendar => "Calendar",
            VaultSubTab::Search => "Search",
        }
    }

    const fn index(self) -> usize {
        match self {
            VaultSubTab::Sources => 0,
            VaultSubTab::Tree => 1,
            VaultSubTab::Note => 2,
            VaultSubTab::Backlinks => 3,
            VaultSubTab::Tags => 4,
            VaultSubTab::Graph => 5,
            VaultSubTab::Calendar => 6,
            VaultSubTab::Search => 7,
        }
    }

    const fn from_index(index: usize) -> VaultSubTab {
        match index % 8 {
            0 => VaultSubTab::Sources,
            1 => VaultSubTab::Tree,
            2 => VaultSubTab::Note,
            3 => VaultSubTab::Backlinks,
            4 => VaultSubTab::Tags,
            5 => VaultSubTab::Graph,
            6 => VaultSubTab::Calendar,
            _ => VaultSubTab::Search,
        }
    }

    pub const fn next(self) -> VaultSubTab {
        VaultSubTab::from_index(self.index() + 1)
    }

    pub const fn prev(self) -> VaultSubTab {
        VaultSubTab::from_index(self.index() + 7)
    }
}

// ---------------------------------------------------------------------------
// View data rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultSourceRow {
    pub source_id: String,
    pub scope: String,
    pub kind: String,
    pub location: String,
    pub clearance: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultTreeRow {
    pub scope: String,
    pub path: String,
    pub depth: usize,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultBacklinkRow {
    pub from_path: String,
    pub context: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultTagRow {
    pub tag: String,
    pub count: usize,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultGraphEdge {
    pub from: String,
    pub to: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultCalendarRow {
    pub date: String,
    pub title: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VaultSearchHitRow {
    pub path: String,
    pub score: f64,
    pub snippet: String,
}

/// Plain, daemon-free state for the Vault view.
#[derive(Debug, Clone, Default)]
pub struct VaultViewData {
    pub sub_tab: VaultSubTab,
    pub discovery_has_domain: bool,
    pub discovery_confirmed: bool,
    pub discovery_sources_profiled: u64,
    pub sources: Vec<VaultSourceRow>,
    pub tree_entries: Vec<VaultTreeRow>,
    pub note_path: Option<String>,
    pub note_title: Option<String>,
    pub note_body: Option<String>,
    pub backlinks: Vec<VaultBacklinkRow>,
    pub tags: Vec<VaultTagRow>,
    pub graph_nodes: Vec<String>,
    pub graph_edges: Vec<VaultGraphEdge>,
    pub calendar_month: Option<String>,
    pub calendar_entries: Vec<VaultCalendarRow>,
    pub search_query: Option<String>,
    pub search_hits: Vec<VaultSearchHitRow>,
    pub selected: usize,
    pub loading: bool,
    pub error: Option<String>,
}

fn active_list_len(data: &VaultViewData) -> usize {
    match data.sub_tab {
        VaultSubTab::Sources => data.sources.len(),
        VaultSubTab::Tree => data.tree_entries.len(),
        VaultSubTab::Note => {
            usize::from(
                data.note_path.is_some() || data.note_title.is_some() || data.note_body.is_some(),
            )
        }
        VaultSubTab::Backlinks => data.backlinks.len(),
        VaultSubTab::Tags => data.tags.len(),
        VaultSubTab::Graph => data.graph_nodes.len() + data.graph_edges.len(),
        VaultSubTab::Calendar => data.calendar_entries.len(),
        VaultSubTab::Search => data.search_hits.len(),
    }
}

impl VaultViewData {
    /// Move the selection within the active sub-tab list, clamped to range.
    pub fn move_selection(&mut self, delta: isize) {
        let len = active_list_len(self);
        if len == 0 {
            self.selected = 0;
            return;
        }
        let max = (len - 1) as isize;
        self.selected = (self.selected as isize + delta).clamp(0, max) as usize;
    }

    /// Advance to the next sub-tab (wrapping) and reset the selection.
    pub fn next_tab(&mut self) {
        self.sub_tab = self.sub_tab.next();
        self.selected = 0;
    }

    /// Go back to the previous sub-tab (wrapping) and reset the selection.
    pub fn prev_tab(&mut self) {
        self.sub_tab = self.sub_tab.prev();
        self.selected = 0;
    }
}

// ---------------------------------------------------------------------------
// Renderer helpers
// ---------------------------------------------------------------------------

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw)
}

fn clean_multiline(raw: &str) -> Vec<String> {
    sanitize_multiline_text(raw)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn filter_needle(filter: &str) -> String {
    clean(filter).trim().to_ascii_lowercase()
}

fn matches_any(needle: &str, fields: &[&str]) -> bool {
    needle.is_empty()
        || fields
            .iter()
            .any(|field| clean(field).to_ascii_lowercase().contains(needle))
}

fn kv_line(theme: &Theme, label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<14}"), theme.secondary_style()),
        Span::styled(value, theme.base_style()),
    ])
}

fn plain_line(text: String, style: Style) -> Line<'static> {
    Line::from(Span::styled(text, style))
}

fn marker(data: &VaultViewData, index: usize) -> &'static str {
    if index == data.selected {
        ">"
    } else {
        " "
    }
}

fn row_style(theme: &Theme, selected: bool) -> Style {
    if selected {
        theme.focus_style()
    } else {
        theme.secondary_style()
    }
}

fn clip_line(line: &Line<'static>, max_cols: usize) -> Line<'static> {
    if max_cols == 0 {
        return Line::from("");
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut remaining = max_cols;
    for span in &line.spans {
        if remaining == 0 {
            break;
        }
        let mut kept = String::new();
        for ch in span.content.chars() {
            let width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if width > remaining {
                break;
            }
            kept.push(ch);
            remaining -= width;
        }
        if !kept.is_empty() {
            spans.push(Span::styled(kept, span.style));
        }
    }
    Line::from(spans)
}

fn tab_bar_line(
    data: &VaultViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    max_cols: usize,
) -> Line<'static> {
    if max_cols == 0 {
        return Line::from("");
    }
    let active_index = data.sub_tab.index();
    let width_of = |tab: VaultSubTab| -> usize {
        UnicodeWidthStr::width(tab.label())
            + if tab == data.sub_tab {
                UnicodeWidthStr::width(glyphs.active)
            } else {
                0
            }
    };
    let total: usize = VaultSubTab::ALL.iter().map(|tab| width_of(*tab)).sum::<usize>()
        + 2 * (VaultSubTab::ALL.len() - 1);

    let (lo, hi) = if total <= max_cols {
        (0, VaultSubTab::ALL.len() - 1)
    } else {
        // Window around the active tab: expand right, then left, repeat.
        let mut lo = active_index;
        let mut hi = active_index;
        let mut used = width_of(data.sub_tab);
        loop {
            let mut progressed = false;
            if hi + 1 < VaultSubTab::ALL.len() {
                let need = 2 + UnicodeWidthStr::width(VaultSubTab::ALL[hi + 1].label());
                if used + need <= max_cols {
                    hi += 1;
                    used += need;
                    progressed = true;
                }
            }
            if lo > 0 {
                let need = 2 + UnicodeWidthStr::width(VaultSubTab::ALL[lo - 1].label());
                if used + need <= max_cols {
                    lo -= 1;
                    used += need;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        (lo, hi)
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    for index in lo..=hi {
        if index > lo {
            spans.push(Span::styled("  ".to_owned(), theme.muted_style()));
        }
        let tab = VaultSubTab::ALL[index];
        if tab == data.sub_tab {
            spans.push(Span::styled(
                format!("{}{}", glyphs.active, tab.label()),
                theme.focus_style(),
            ));
        } else {
            spans.push(Span::styled(tab.label().to_owned(), theme.secondary_style()));
        }
    }
    Line::from(spans)
}

fn discovery_line(data: &VaultViewData, theme: &Theme) -> Line<'static> {
    if data.discovery_confirmed {
        plain_line(
            format!(
                "Discovery: confirmed | {} sources profiled",
                data.discovery_sources_profiled
            ),
            theme.success_style(),
        )
    } else if data.discovery_has_domain {
        plain_line(
            format!(
                "Discovery: draft ready - confirm in Onboarding ({} profiled)",
                data.discovery_sources_profiled
            ),
            theme.warning_style(),
        )
    } else {
        plain_line(
            format!(
                "Discovery: no domain yet - run Onboarding to profile sources ({} profiled)",
                data.discovery_sources_profiled
            ),
            theme.warning_style(),
        )
    }
}

// ---------------------------------------------------------------------------
// Sub-tab bodies
// ---------------------------------------------------------------------------

fn sources_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    if data.sources.is_empty() {
        return vec![
            plain_line("No vault sources.".to_owned(), theme.muted_style()),
            plain_line(
                "Add one with: sovereign vault add-source <path>".to_owned(),
                theme.secondary_style(),
            ),
        ];
    }
    let mut lines = Vec::new();
    for (index, row) in data.sources.iter().enumerate() {
        if !matches_any(
            needle,
            &[
                &row.source_id,
                &row.scope,
                &row.kind,
                &row.location,
                &row.clearance,
            ],
        ) {
            continue;
        }
        let enabled = if row.enabled { "enabled" } else { "disabled" };
        let text = format!(
            "{marker} {source_id}  {scope}  {kind}  {clearance}  {enabled}  {location}",
            marker = marker(data, index),
            source_id = clean(&row.source_id),
            scope = clean(&row.scope),
            kind = clean(&row.kind),
            clearance = clean(&row.clearance),
            location = clean(&row.location),
        );
        lines.push(plain_line(text, row_style(theme, index == data.selected)));
    }
    if lines.is_empty() {
        lines.push(plain_line(
            "(no sources match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn tree_connector(depth: usize) -> String {
    if depth == 0 {
        return String::new();
    }
    let mut out = String::new();
    for _ in 0..depth.saturating_sub(1) {
        out.push_str("|  ");
    }
    out.push_str("|-- ");
    out
}

fn tree_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    if data.tree_entries.is_empty() {
        return vec![plain_line(
            "No vault tree entries.".to_owned(),
            theme.muted_style(),
        )];
    }
    let mut lines = Vec::new();
    for (index, row) in data.tree_entries.iter().enumerate() {
        if !matches_any(needle, &[&row.path, &row.scope]) {
            continue;
        }
        let mut display_path = clean(&row.path);
        if row.is_dir && !display_path.ends_with('/') {
            display_path.push('/');
        }
        let main = format!(
            "{marker}{connector}",
            marker = marker(data, index),
            connector = tree_connector(row.depth),
        );
        let style = row_style(theme, index == data.selected);
        lines.push(Line::from(vec![
            Span::styled(format!("{main}{display_path}"), style),
            Span::styled(format!("  [{}]", clean(&row.scope)), theme.muted_style()),
        ]));
    }
    if lines.is_empty() {
        lines.push(plain_line(
            "(no tree entries match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn note_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    let has_note =
        data.note_path.is_some() || data.note_title.is_some() || data.note_body.is_some();
    if !has_note {
        return vec![
            plain_line("No note selected.".to_owned(), theme.muted_style()),
            plain_line(
                "Open a note from Tree or Search.".to_owned(),
                theme.secondary_style(),
            ),
        ];
    }
    if !needle.is_empty() {
        let path = data.note_path.as_deref().unwrap_or("");
        let title = data.note_title.as_deref().unwrap_or("");
        let body = data.note_body.as_deref().unwrap_or("");
        if !matches_any(needle, &[path, title, body]) {
            return vec![plain_line(
                "(note does not match filter)".to_owned(),
                theme.muted_style(),
            )];
        }
    }
    let mut lines = Vec::new();
    if let Some(path) = data.note_path.as_deref() {
        lines.push(kv_line(theme, "path", clean(path)));
    }
    if let Some(title) = data.note_title.as_deref().filter(|value| !value.trim().is_empty()) {
        lines.push(kv_line(theme, "title", clean(title)));
    }
    if let Some(body) = data.note_body.as_deref().filter(|value| !value.trim().is_empty()) {
        lines.push(Line::from(""));
        for body_line in clean_multiline(body) {
            lines.push(plain_line(body_line, theme.secondary_style()));
        }
    }
    lines
}

fn backlinks_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    if data.backlinks.is_empty() {
        return vec![plain_line("No backlinks.".to_owned(), theme.muted_style())];
    }
    let mut lines = Vec::new();
    for (index, row) in data.backlinks.iter().enumerate() {
        if !matches_any(needle, &[&row.from_path, &row.context]) {
            continue;
        }
        let text = format!(
            "{marker} {from}  {context}",
            marker = marker(data, index),
            from = clean(&row.from_path),
            context = clean(&row.context),
        );
        lines.push(plain_line(text, row_style(theme, index == data.selected)));
    }
    if lines.is_empty() {
        lines.push(plain_line(
            "(no backlinks match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn tags_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    if data.tags.is_empty() {
        return vec![plain_line("No tags.".to_owned(), theme.muted_style())];
    }
    let mut lines = Vec::new();
    for (index, row) in data.tags.iter().enumerate() {
        if !matches_any(needle, &[&row.tag, &row.scope]) {
            continue;
        }
        let text = format!(
            "{marker} {tag} ({count})  [{scope}]",
            marker = marker(data, index),
            tag = clean(&row.tag),
            count = row.count,
            scope = clean(&row.scope),
        );
        lines.push(plain_line(text, row_style(theme, index == data.selected)));
    }
    if lines.is_empty() {
        lines.push(plain_line(
            "(no tags match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn graph_body(
    data: &VaultViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    needle: &str,
) -> Vec<Line<'static>> {
    if data.graph_nodes.is_empty() && data.graph_edges.is_empty() {
        return vec![plain_line("No graph data.".to_owned(), theme.muted_style())];
    }
    let arrow = if glyphs.unicode { "\u{2192}" } else { "->" };

    let visible_nodes: Vec<usize> = data
        .graph_nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| matches_any(needle, &[node.as_str()]))
        .map(|(index, _)| index)
        .collect();
    let visible_edges: Vec<usize> = data
        .graph_edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| matches_any(needle, &[&edge.from, &edge.to, &edge.label]))
        .map(|(index, _)| index)
        .collect();

    let mut lines = Vec::new();
    if !data.graph_nodes.is_empty() {
        lines.push(plain_line(
            format!("Nodes ({})", visible_nodes.len()),
            theme.muted_style(),
        ));
        for (visible_pos, &index) in visible_nodes.iter().enumerate() {
            let text = format!(
                "{marker} {node}",
                marker = marker(data, visible_pos),
                node = clean(&data.graph_nodes[index]),
            );
            lines.push(plain_line(
                text,
                row_style(theme, visible_pos == data.selected),
            ));
        }
    }
    if !data.graph_edges.is_empty() {
        lines.push(plain_line(
            format!("Edges ({})", visible_edges.len()),
            theme.muted_style(),
        ));
        let node_offset = visible_nodes.len();
        for (visible_pos, &index) in visible_edges.iter().enumerate() {
            let edge = &data.graph_edges[index];
            let combined = node_offset + visible_pos;
            let mut text = format!(
                "{marker} {from} {arrow} {to}",
                marker = if combined == data.selected { ">" } else { " " },
                from = clean(&edge.from),
                to = clean(&edge.to),
            );
            if !edge.label.trim().is_empty() {
                text.push_str(&format!(" ({})", clean(&edge.label)));
            }
            lines.push(plain_line(text, row_style(theme, combined == data.selected)));
        }
    }
    if visible_nodes.is_empty() && visible_edges.is_empty() && !needle.is_empty() {
        lines.push(plain_line(
            "(no graph items match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn calendar_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(month) = data
        .calendar_month
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        lines.push(kv_line(theme, "month", clean(month)));
    }
    if data.calendar_entries.is_empty() {
        lines.push(plain_line(
            "No calendar entries.".to_owned(),
            theme.muted_style(),
        ));
        return lines;
    }
    let mut matched_any = false;
    for (index, row) in data.calendar_entries.iter().enumerate() {
        if !matches_any(needle, &[&row.date, &row.title, &row.scope]) {
            continue;
        }
        matched_any = true;
        let title = if row.title.trim().is_empty() {
            "-".to_owned()
        } else {
            clean(&row.title)
        };
        let text = format!(
            "{marker} {date}  {title}  [{scope}]",
            marker = marker(data, index),
            date = clean(&row.date),
            scope = clean(&row.scope),
        );
        lines.push(plain_line(text, row_style(theme, index == data.selected)));
    }
    if !matched_any {
        lines.push(plain_line(
            "(no calendar entries match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn search_body(data: &VaultViewData, theme: &Theme, needle: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(query) = data
        .search_query
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        lines.push(kv_line(theme, "query", clean(query)));
    }
    if data.search_hits.is_empty() {
        lines.push(plain_line("No search hits.".to_owned(), theme.muted_style()));
        return lines;
    }
    let mut matched_any = false;
    for (index, row) in data.search_hits.iter().enumerate() {
        if !matches_any(needle, &[&row.path, &row.snippet]) {
            continue;
        }
        matched_any = true;
        let text = format!(
            "{marker} {path}  score={score:.2}  {snippet}",
            marker = marker(data, index),
            path = clean(&row.path),
            score = row.score,
            snippet = clean(&row.snippet),
        );
        lines.push(plain_line(text, row_style(theme, index == data.selected)));
    }
    if !matched_any {
        lines.push(plain_line(
            "(no search hits match filter)".to_owned(),
            theme.muted_style(),
        ));
    }
    lines
}

fn body_lines(
    data: &VaultViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    needle: &str,
) -> Vec<Line<'static>> {
    match data.sub_tab {
        VaultSubTab::Sources => sources_body(data, theme, needle),
        VaultSubTab::Tree => tree_body(data, theme, needle),
        VaultSubTab::Note => note_body(data, theme, needle),
        VaultSubTab::Backlinks => backlinks_body(data, theme, needle),
        VaultSubTab::Tags => tags_body(data, theme, needle),
        VaultSubTab::Graph => graph_body(data, theme, glyphs, needle),
        VaultSubTab::Calendar => calendar_body(data, theme, needle),
        VaultSubTab::Search => search_body(data, theme, needle),
    }
}

// ---------------------------------------------------------------------------
// Renderer entrypoint
// ---------------------------------------------------------------------------

/// Render the Vault view as styled lines.
///
/// Layout: a one-line sub-tab bar, a discovery status strip, an optional
/// filter indicator, then the active sub-tab body. `loading` and `error`
/// replace the body. The result holds at most `max_rows` lines, each clipped
/// to `max_cols` columns by unicode width. `tick` drives the calm spinner.
pub fn render_vault_lines(
    data: &VaultViewData,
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
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(tab_bar_line(data, theme, glyphs, max_cols));
    lines.push(discovery_line(data, theme));

    let needle = filter_needle(filter);
    if !needle.is_empty() {
        lines.push(plain_line(
            format!("filter: {}", clean(filter)),
            theme.muted_style(),
        ));
    }

    if data.loading {
        lines.push(plain_line(
            format!("{} Loading vault...", glyphs.running_frame(tick)),
            theme.accent_style(),
        ));
    } else if let Some(error) = data.error.as_deref().filter(|value| !value.trim().is_empty()) {
        lines.push(plain_line(
            format!("Error: {}", clean(error)),
            theme.danger_style(),
        ));
        lines.push(plain_line(
            "Press r to retry.".to_owned(),
            theme.muted_style(),
        ));
    } else {
        lines.extend(body_lines(data, theme, glyphs, &needle));
    }

    lines
        .iter()
        .map(|line| clip_line(line, max_cols))
        .take(max_rows)
        .collect()
}
