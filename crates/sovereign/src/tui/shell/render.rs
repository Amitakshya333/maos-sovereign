//! Phase 2 shell rendering: single-rule three-pane layout, status bar,
//! Cockpit/Ring/Approvals views, placeholder views, and modals.
//!
//! Pane separation uses ONE vertical rule column between panes and ONE
//! horizontal rule above the status bar. No nested bordered boxes are used
//! for panes; only modals get a single bordered block (after `Clear`).
//! Every daemon-supplied string is sanitized before it reaches the buffer.

use super::approval_card::{ApprovalTier, BoundApprovalCard};
use super::state::{ConnectionState, FocusPane, LayoutHitMap, ShellState, StatusSnapshot, ViewId};
use super::theme::Theme;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

const RAIL_WIDTH: u16 = 22;
const INSPECTOR_WIDTH: u16 = 38;

/// Single-cell geometric icons for each view (verified width 1, no emojis).
pub fn view_icon(view: ViewId, unicode: bool) -> &'static str {
    if !unicode {
        return match view {
            ViewId::Cockpit => "*",
            ViewId::Ring => "@",
            ViewId::Approvals => "!",
            ViewId::Chat => ">",
            ViewId::Code => "#",
            ViewId::Inbox => "+",
            ViewId::Mail => "M",
            ViewId::Routines => "~",
            ViewId::Vault => "=",
            ViewId::Settings => "%",
            ViewId::Activity => "-",
            ViewId::Contacts => "o",
            ViewId::Library => "L",
            ViewId::Memory => "m",
            ViewId::Evidence => "v",
            ViewId::Knowledge => "K",
            ViewId::Models => "^",
            ViewId::Artifacts => "A",
            ViewId::Monitor => ":",
        };
    }
    match view {
        ViewId::Cockpit => "◈",
        ViewId::Ring => "◎",
        ViewId::Approvals => "◉",
        ViewId::Chat => "◇",
        ViewId::Code => "›",
        ViewId::Inbox => "▪",
        ViewId::Mail => "▫",
        ViewId::Routines => "○",
        ViewId::Vault => "▣",
        ViewId::Settings => "≡",
        ViewId::Activity => "∙",
        ViewId::Contacts => "◦",
        ViewId::Library => "▤",
        ViewId::Memory => "●",
        ViewId::Evidence => "✓",
        ViewId::Knowledge => "◆",
        ViewId::Models => "▴",
        ViewId::Artifacts => "▸",
        ViewId::Monitor => "≈",
    }
}

fn rail_badge_count(state: &ShellState, view: ViewId) -> Option<(String, bool)> {
    match view {
        ViewId::Approvals => {
            let n = state.approvals.cards.len();
            (n > 0).then(|| (format!("{}{n}", state.glyphs.badge), true))
        }
        ViewId::Inbox => {
            let n = state.views.workspace.inbox_needs_you;
            (n > 0).then(|| (format!("{n}"), true))
        }
        ViewId::Mail => {
            let n = state
                .views
                .workspace
                .mail_messages
                .iter()
                .filter(|m| m.unread)
                .count();
            (n > 0).then(|| (format!("{n}"), false))
        }
        ViewId::Ring => {
            if state.active_run_id.is_some() {
                Some((state.glyphs.running_frame(state.tick).to_owned(), true))
            } else if !state.ring_feed.is_empty() {
                Some((state.ring_feed.len().to_string(), false))
            } else {
                None
            }
        }
        ViewId::Vault => {
            let n = state.views.vault.sources.len();
            (n > 0).then(|| (n.to_string(), false))
        }
        ViewId::Routines => {
            let n = state
                .views
                .workspace
                .routines
                .iter()
                .filter(|r| r.enabled)
                .count();
            (n > 0).then(|| (n.to_string(), false))
        }
        _ => None,
    }
}

struct KpiCard {
    label: String,
    value: String,
    detail: String,
    value_style: Style,
}

fn pad_to_width(text: &str, width: usize) -> String {
    let clipped = clip_width(text, width);
    let used = UnicodeWidthStr::width(clipped.as_str());
    if used < width {
        format!("{clipped}{}", " ".repeat(width - used))
    } else {
        clipped
    }
}

fn render_kpi_cards(
    cards: &[KpiCard],
    max_cols: usize,
    state: &ShellState,
) -> Vec<Line<'static>> {
    if cards.is_empty() || max_cols < 18 {
        return Vec::new();
    }
    let g = &state.glyphs;
    let theme = &state.theme;
    let columns = if max_cols >= 82 {
        3
    } else if max_cols >= 50 {
        2
    } else {
        1
    };
    let gap = 2usize;
    let card_w = max_cols
        .saturating_sub(gap * (columns - 1))
        / columns;
    if card_w < 12 {
        return Vec::new();
    }
    let inner_w = card_w.saturating_sub(4);
    let border_style = theme.rule_style();
    let mut lines = Vec::new();

    for chunk in cards.chunks(columns) {
        let mut top_spans = Vec::new();
        let mut label_spans = Vec::new();
        let mut value_spans = Vec::new();
        let mut detail_spans = Vec::new();
        let mut bot_spans = Vec::new();

        for (i, card) in chunk.iter().enumerate() {
            if i > 0 {
                let spacer = " ".repeat(gap);
                top_spans.push(Span::raw(spacer.clone()));
                label_spans.push(Span::raw(spacer.clone()));
                value_spans.push(Span::raw(spacer.clone()));
                detail_spans.push(Span::raw(spacer.clone()));
                bot_spans.push(Span::raw(spacer));
            }
            let h = g.h_rule.repeat(card_w.saturating_sub(2));
            top_spans.push(Span::styled(
                format!("{}{h}{}", g.round_tl(), g.round_tr()),
                border_style,
            ));
            bot_spans.push(Span::styled(
                format!("{}{h}{}", g.round_bl(), g.round_br()),
                border_style,
            ));

            label_spans.push(Span::styled(format!("{} ", g.v_rule), border_style));
            label_spans.push(Span::styled(
                pad_to_width(&card.label, inner_w),
                theme.muted_style(),
            ));
            label_spans.push(Span::styled(format!(" {}", g.v_rule), border_style));

            value_spans.push(Span::styled(format!("{} ", g.v_rule), border_style));
            value_spans.push(Span::styled(
                pad_to_width(&card.value, inner_w),
                card.value_style,
            ));
            value_spans.push(Span::styled(format!(" {}", g.v_rule), border_style));

            detail_spans.push(Span::styled(format!("{} ", g.v_rule), border_style));
            detail_spans.push(Span::styled(
                pad_to_width(&card.detail, inner_w),
                theme.secondary_style(),
            ));
            detail_spans.push(Span::styled(format!(" {}", g.v_rule), border_style));
        }

        lines.push(Line::from(top_spans));
        lines.push(Line::from(label_spans));
        lines.push(Line::from(value_spans));
        lines.push(Line::from(detail_spans));
        lines.push(Line::from(bot_spans));
    }
    lines
}

fn section_header_line(
    state: &ShellState,
    title: &str,
    meta: &[&str],
    max_cols: usize,
) -> Line<'static> {
    let g = &state.glyphs;
    let theme = &state.theme;
    let diamond = format!("{} ", g.diamond());
    let title_clean = clip_width(
        &clean(title),
        max_cols.saturating_sub(UnicodeWidthStr::width(diamond.as_str())),
    );
    let mut used =
        UnicodeWidthStr::width(diamond.as_str()) + UnicodeWidthStr::width(title_clean.as_str());
    let mut spans = vec![
        Span::styled(diamond, theme.accent_style().add_modifier(Modifier::BOLD)),
        Span::styled(
            title_clean,
            theme.accent_style().add_modifier(Modifier::BOLD),
        ),
    ];
    let sep = g.mid_dot();
    let sep_w = UnicodeWidthStr::width(sep);
    for item in meta {
        let cleaned = clean(item);
        if cleaned.trim().is_empty() {
            continue;
        }
        let item_w = UnicodeWidthStr::width(cleaned.as_str());
        if used + sep_w + item_w > max_cols {
            break;
        }
        spans.push(Span::styled(sep.to_owned(), theme.muted_style()));
        spans.push(Span::styled(cleaned, theme.muted_style()));
        used += sep_w + item_w;
    }
    Line::from(spans)
}

fn centered_pad(content_w: usize, max_cols: usize) -> String {
    " ".repeat(max_cols.saturating_sub(content_w) / 2)
}

fn compact_brand_line(state: &ShellState, max_cols: usize) -> Line<'static> {
    let g = &state.glyphs;
    let theme = &state.theme;
    let subtitle = "SOVEREIGN LOCAL MISSION CONTROL";
    let brand = format!("{} MAOS SOVEREIGN", g.diamond());
    let sep = g.mid_dot();
    let full_w = UnicodeWidthStr::width(brand.as_str())
        + UnicodeWidthStr::width(sep)
        + UnicodeWidthStr::width(subtitle);
    if full_w <= max_cols {
        let pad = centered_pad(full_w, max_cols);
        Line::from(vec![
            Span::raw(pad),
            Span::styled(brand, theme.accent_style().add_modifier(Modifier::BOLD)),
            Span::styled(sep.to_owned(), theme.muted_style()),
            Span::styled(subtitle.to_owned(), theme.muted_style()),
        ])
    } else {
        let short_brand = clip_width(&brand, max_cols);
        let pad = centered_pad(UnicodeWidthStr::width(short_brand.as_str()), max_cols);
        Line::from(vec![
            Span::raw(pad),
            Span::styled(
                short_brand,
                theme.accent_style().add_modifier(Modifier::BOLD),
            ),
        ])
    }
}

fn wordmark_lines(state: &ShellState, max_cols: usize, max_rows: usize) -> Vec<Line<'static>> {
    let g = &state.glyphs;
    let theme = &state.theme;
    let subtitle = "SOVEREIGN LOCAL MISSION CONTROL";
    let rule_w = max_cols.min(72);
    let accent_rule = format!(
        "{}{}",
        centered_pad(rule_w, max_cols),
        g.h_rule.repeat(rule_w)
    );
    if g.unicode && max_cols >= 72 && max_rows >= 32 {
        let row1 = "█▀▄▀█ ▄▀█ █▀█ █▀   █▀ █▀█ █ █ █▀▀ █▀█ █▀▀ █ █▀▀▀ █▄ █";
        let row2 = "█ ▀ █ █▀█ █▄█ ▄█   ▄█ █▄█ ▀▄▀ ██▄ █▀▄ ██▄ █ █▄██ █ ▀█";
        let art_pad = centered_pad(UnicodeWidthStr::width(row1), max_cols);
        let sub_text = format!("{} {subtitle}", g.diamond());
        let sub_pad = centered_pad(UnicodeWidthStr::width(sub_text.as_str()), max_cols);
        vec![
            Line::from(Span::styled(
                format!("{art_pad}{row1}"),
                theme.accent_style().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!("{art_pad}{row2}"),
                theme.secondary_style(),
            )),
            Line::from(vec![
                Span::raw(sub_pad),
                Span::styled(format!("{} ", g.diamond()), theme.accent_style()),
                Span::styled(subtitle.to_owned(), theme.muted_style()),
            ]),
            Line::from(Span::styled(accent_rule, theme.rule_style())),
        ]
    } else {
        vec![
            compact_brand_line(state, max_cols),
            Line::from(Span::styled(accent_rule, theme.rule_style())),
        ]
    }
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

fn kv_line(theme: &Theme, label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<14}"), theme.secondary_style()),
        Span::raw(value),
    ])
}

fn is_violation_net(snapshot: &StatusSnapshot) -> bool {
    clean(&snapshot.net_label).eq_ignore_ascii_case("VIOLATION")
}

fn danger_segment(state: &ShellState) -> Option<String> {
    let snapshot = &state.status;
    let mut parts: Vec<&str> = Vec::new();
    if is_violation_net(snapshot) {
        parts.push("VIOLATION");
    }
    if snapshot.audit_tampered {
        parts.push("AUDIT TAMPERED");
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" | "))
    }
}

fn pending_counts(state: &ShellState) -> (usize, usize) {
    let strict = state
        .approvals
        .cards
        .iter()
        .filter(|card| card.tier == ApprovalTier::Strict || card.is_email_send)
        .count();
    (state.approvals.cards.len(), strict)
}

fn pending_segment(state: &ShellState) -> String {
    let (pending, strict) = pending_counts(state);
    if strict > 0 {
        format!("{pending} pending ({strict} strict)")
    } else {
        format!("{pending} pending")
    }
}

fn vram_label(snapshot: &StatusSnapshot) -> Option<String> {
    match (snapshot.vram_used_mb, snapshot.vram_total_mb) {
        (Some(used), Some(total)) => Some(format!(
            "{:.1}/{:.1} GB",
            used as f64 / 1024.0,
            total as f64 / 1024.0
        )),
        (Some(used), None) => Some(format!("{:.1} GB used", used as f64 / 1024.0)),
        (None, Some(total)) => Some(format!("{:.1} GB total", total as f64 / 1024.0)),
        (None, None) => None,
    }
}

fn model_segment(snapshot: &StatusSnapshot) -> Option<String> {
    let model = snapshot
        .model_resident
        .as_deref()
        .map(clean)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    match (model, vram_label(snapshot)) {
        (Some(model), Some(vram)) => Some(format!("{model} {vram}")),
        (Some(model), None) => Some(model),
        (None, vram) => vram,
    }
}

/// Status-bar segments in strict priority order (never reordered):
/// 1 danger, 2 pending, 3 net scope, 4 audit, 5 model+VRAM, 6 key hints.
fn bar_segments(state: &ShellState, include_hints: bool) -> Vec<String> {
    let snapshot = &state.status;
    let mut segments: Vec<String> = Vec::new();
    if let Some(danger) = danger_segment(state) {
        segments.push(danger);
    }
    segments.push(pending_segment(state));
    if !is_violation_net(snapshot) {
        let net = clean(&snapshot.net_label);
        if !net.trim().is_empty() && !net.eq_ignore_ascii_case("unknown") {
            segments.push(net);
        }
    }
    if snapshot.audit_ok {
        segments.push("audit ok".to_owned());
    }
    if let Some(model) = model_segment(snapshot) {
        segments.push(model);
    }
    if include_hints {
        segments.push("Ctrl+K ?".to_owned());
    }
    segments
}

fn build_status_bar_text_inner(state: &ShellState, width: usize, include_hints: bool) -> String {
    let segments = bar_segments(state, include_hints);
    let mut joined = String::new();
    for (index, segment) in segments.iter().enumerate() {
        let candidate = if joined.is_empty() {
            segment.clone()
        } else {
            format!("{joined} | {segment}")
        };
        if index == 0 || UnicodeWidthStr::width(candidate.as_str()) <= width {
            joined = candidate;
        } else {
            break;
        }
    }
    joined
}

/// Build the one-line status bar, dropping the lowest-priority segments
/// (6, then 5, ...) until the text fits `width`. Segment 1
/// (`VIOLATION` / `AUDIT TAMPERED`) is kept intact always.
pub fn build_status_bar_text(state: &ShellState, width: usize) -> String {
    build_status_bar_text_inner(state, width, true)
}

fn connection_text(state: &ShellState) -> String {
    match &state.connection {
        ConnectionState::Loading => "loading".to_owned(),
        ConnectionState::Connected => "connected".to_owned(),
        ConnectionState::Reconnecting {
            attempt,
            next_retry_ms,
            reason,
        } => format!(
            "reconnecting attempt {attempt} retry in {next_retry_ms} ms: {}",
            clean(reason)
        ),
        ConnectionState::Disconnected { reason } => format!("disconnected: {}", clean(reason)),
        ConnectionState::DaemonDown { reason } => format!("daemon-down: {}", clean(reason)),
        ConnectionState::Stale { age_secs } => format!("stale {age_secs}s"),
    }
}

fn banner_text(state: &ShellState) -> Option<(&str, bool)> {
    state
        .banner
        .as_ref()
        .map(|(text, is_error)| (text.as_str(), *is_error))
}

fn draw_h_rule(frame: &mut Frame<'_>, area: Rect, state: &ShellState) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rule = state.glyphs.h_rule.to_string().repeat(area.width as usize);
    let _ = frame.buffer_mut().set_stringn(
        area.x,
        area.y,
        &rule,
        area.width as usize,
        state.theme.rule_style(),
    );
}

fn draw_v_rule(frame: &mut Frame<'_>, x: u16, area: Rect, state: &ShellState) {
    let rule = state.glyphs.v_rule.to_string();
    for y in area.y..area.y.saturating_add(area.height) {
        let _ = frame
            .buffer_mut()
            .set_stringn(x, y, &rule, 1, state.theme.rule_style());
    }
}

fn render_lines(frame: &mut Frame<'_>, area: Rect, lines: Vec<Line<'static>>, style: Style) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let paragraph = Paragraph::new(lines)
        .style(style)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn render_status_bar(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let has_danger = danger_segment(state).is_some();
    let bar_bg = if has_danger {
        state.theme.danger_style()
    } else {
        state.theme.surface_style()
    };
    frame.buffer_mut().set_style(area, bar_bg);
    let inner_w = (area.width as usize).saturating_sub(3);
    let text = build_status_bar_text(state, inner_w);
    let dot_style = if has_danger {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else if matches!(state.connection, ConnectionState::Connected) {
        state.theme.success_style()
    } else {
        state.theme.warning_style()
    };
    let dot = format!("{} ", state.glyphs.status_dot());
    let text_style = if has_danger {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else {
        state.theme.surface_style().fg(state.theme.text_2)
    };

    if has_danger {
        let line = Line::from(vec![
            Span::styled(format!(" {dot}"), dot_style),
            Span::styled(text, text_style),
        ]);
        frame.render_widget(Paragraph::new(line).style(bar_bg), area);
        return;
    }

    let keycaps: &[(&str, &str)] = &[
        ("Ctrl+K", "Palette"),
        (":", "Prompt"),
        ("F2", "Inspect"),
        ("F3", "Rail"),
        ("?", "Help"),
    ];
    let keycap_plain_w: usize = keycaps
        .iter()
        .map(|(k, l)| UnicodeWidthStr::width(*k) + 2 + 1 + UnicodeWidthStr::width(*l) + 2)
        .sum();
    // Omit redundant trailing `Ctrl+K ?` when the full keycap bar fits on the right.
    let compact_text = build_status_bar_text_inner(state, inner_w, false);
    let compact_left_used =
        1 + UnicodeWidthStr::width(dot.as_str()) + UnicodeWidthStr::width(compact_text.as_str());
    let show_keycaps = (area.width as usize) > compact_left_used + keycap_plain_w + 3;
    let display_text = if show_keycaps { compact_text } else { text };
    let left_used =
        1 + UnicodeWidthStr::width(dot.as_str()) + UnicodeWidthStr::width(display_text.as_str());
    let mut spans = vec![
        Span::styled(format!(" {dot}"), dot_style),
        Span::styled(display_text, text_style),
    ];
    if show_keycaps {
        let pad = (area.width as usize).saturating_sub(left_used + keycap_plain_w);
        spans.push(Span::styled(" ".repeat(pad), bar_bg));
        for (key, label) in keycaps {
            spans.push(Span::styled(
                format!(" {key} "),
                state.theme.keycap_style(),
            ));
            spans.push(Span::styled(
                format!(" {label} "),
                state.theme.surface_style().fg(state.theme.muted),
            ));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(bar_bg), area);
}

fn render_top_chrome(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let bg = state.theme.surface_style();
    frame.buffer_mut().set_style(area, bg);
    let accent_bar = state.glyphs.active_bar();
    let sep = if state.glyphs.unicode { " › " } else { " / " };
    let icon = view_icon(state.active_view, state.glyphs.unicode);
    let mut left_spans = vec![
        Span::styled(
            format!(" {accent_bar} "),
            state
                .theme
                .surface_style()
                .fg(state.theme.accent_text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "MAOS Sovereign",
            state
                .theme
                .surface_style()
                .fg(state.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            sep.to_owned(),
            state.theme.surface_style().fg(state.theme.muted),
        ),
        Span::styled(
            format!("{icon} "),
            state.theme.surface_style().fg(state.theme.accent_text),
        ),
        Span::styled(
            clean(state.active_view.label()),
            state
                .theme
                .surface_style()
                .fg(state.theme.accent_text)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if state.dry_run {
        left_spans.push(Span::styled(
            "  [dry-run]",
            state
                .theme
                .surface_style()
                .fg(state.theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let focus_tag = match state.focus {
        FocusPane::Main => None,
        FocusPane::Rail => Some("  [Rail]"),
        FocusPane::Inspector => Some("  [Inspector]"),
        FocusPane::Composer => Some("  [Composer]"),
    };
    if let Some(tag) = focus_tag {
        left_spans.push(Span::styled(
            tag,
            state.theme.surface_style().fg(state.theme.muted),
        ));
    }

    let net_seg = if is_violation_net(&state.status) {
        "VIOLATION".to_owned()
    } else {
        clean(&state.status.net_label)
    };
    let mut right_parts = Vec::new();
    if is_violation_net(&state.status) {
        right_parts.push(net_seg.clone());
    }
    right_parts.push(connection_text(state));
    if !is_violation_net(&state.status) {
        right_parts.push(net_seg);
    }
    if let Some(vram) = vram_label(&state.status) {
        right_parts.push(vram);
    }
    let (pending, strict) = pending_counts(state);
    if pending > 0 {
        if strict > 0 {
            right_parts.push(format!("{pending} apr ({strict} strict)"));
        } else {
            right_parts.push(format!("{pending} apr"));
        }
    }
    let pipe = state.glyphs.mid_dot();

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_style = if is_violation_net(&state.status) || state.status.audit_tampered {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else if matches!(state.connection, ConnectionState::Connected) {
        state.theme.surface_style().fg(state.theme.success)
    } else {
        state.theme.surface_style().fg(state.theme.warning)
    };
    let right_budget = (area.width as usize).saturating_sub(left_w + 2);
    if right_budget >= 4 {
        let mut right_joined = String::new();
        for (i, part) in right_parts.iter().enumerate() {
            let candidate = if right_joined.is_empty() {
                part.clone()
            } else {
                format!("{right_joined}{pipe}{part}")
            };
            if UnicodeWidthStr::width(candidate.as_str()) < right_budget {
                right_joined = candidate;
            } else if i == 0 {
                right_joined = clip_width(part, right_budget.saturating_sub(1));
                break;
            } else {
                break;
            }
        }
        if !right_joined.is_empty() {
            let right = format!("{right_joined} ");
            let right_w = UnicodeWidthStr::width(right.as_str());
            let pad = (area.width as usize).saturating_sub(left_w + right_w);
            left_spans.push(Span::styled(" ".repeat(pad), bg));
            left_spans.push(Span::styled(right, right_style));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(left_spans)).style(bg), area);
}

fn render_too_small(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    let status_height: u16 = if area.height >= 2 { 1 } else { 0 };
    let main_height = area.height.saturating_sub(status_height);
    if main_height > 0 && area.width > 0 {
        let mid_y = area.y.saturating_add(main_height / 2);
        let text_y = mid_y.saturating_sub(1).max(area.y);
        let text_height = main_height.clamp(1, 2);
        let text_area = Rect {
            x: area.x,
            y: text_y,
            width: area.width,
            height: text_height,
        };
        let detail = format!("{}x{} - need 80x24", area.width, area.height);
        let lines = vec![
            Line::from("Resize terminal to at least 80x24"),
            Line::from(detail).alignment(Alignment::Center),
        ];
        frame.render_widget(
            Paragraph::new(lines)
                .style(state.theme.base_style())
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: false }),
            text_area,
        );
    }
    if status_height == 1 {
        let status_area = Rect {
            x: area.x,
            y: area.y.saturating_add(area.height.saturating_sub(1)),
            width: area.width,
            height: 1,
        };
        render_status_bar(frame, state, status_area);
    }
}

fn clip_width(text: &str, max_cols: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > max_cols {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

fn rail_row_line(
    state: &ShellState,
    view: ViewId,
    max_cols: usize,
    bar: &str,
) -> Line<'static> {
    let theme = &state.theme;
    let active = view == state.active_view;
    let row_style = if active {
        theme.raised_style().add_modifier(Modifier::BOLD)
    } else {
        theme.frame_style().fg(theme.text_2)
    };
    let marker = if active { bar } else { " " };
    let marker_style = if active {
        theme
            .raised_style()
            .fg(theme.accent_text)
            .add_modifier(Modifier::BOLD)
    } else {
        row_style
    };
    let icon = view_icon(view, state.glyphs.unicode);
    let icon_style = if active {
        theme.raised_style().fg(theme.accent_text)
    } else {
        theme.frame_style().fg(theme.muted)
    };

    if let Some((count_text, emphasized)) = rail_badge_count(state, view) {
        let badge = format!("{count_text} ");
        let badge_w = UnicodeWidthStr::width(badge.as_str());
        // marker(1) + space(1) + icon(1) + space(1) = 4 cols before label
        let label_budget = max_cols.saturating_sub(4 + badge_w + 1);
        let label = clip_width(&clean(view.label()), label_budget);
        let label_w = UnicodeWidthStr::width(label.as_str());
        let pad = max_cols.saturating_sub(4 + label_w + badge_w);
        let badge_style = if emphasized {
            theme.accent_badge_style()
        } else {
            theme.frame_style().fg(theme.muted)
        };
        Line::from(vec![
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(format!("{icon} "), icon_style),
            Span::styled(format!("{label}{}", " ".repeat(pad)), row_style),
            Span::styled(badge, badge_style),
        ])
    } else {
        let chord = format!("{} ", view.g_chord());
        let chord_w = UnicodeWidthStr::width(chord.as_str());
        let label_budget = max_cols.saturating_sub(4 + chord_w + 1);
        let label = clip_width(&clean(view.label()), label_budget);
        let label_w = UnicodeWidthStr::width(label.as_str());
        let pad = max_cols.saturating_sub(4 + label_w + chord_w);
        let chord_style = if active {
            theme.raised_style().fg(theme.accent_text)
        } else {
            theme.frame_style().fg(theme.muted)
        };
        Line::from(vec![
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(format!("{icon} "), icon_style),
            Span::styled(format!("{label}{}", " ".repeat(pad)), row_style),
            Span::styled(chord, chord_style),
        ])
    }
}

const RAIL_GROUPS: &[(&str, &[ViewId])] = &[
    (
        "  WORK",
        &[
            ViewId::Cockpit,
            ViewId::Ring,
            ViewId::Approvals,
            ViewId::Chat,
            ViewId::Code,
            ViewId::Inbox,
            ViewId::Mail,
            ViewId::Routines,
        ],
    ),
    (
        "  KNOWLEDGE",
        &[
            ViewId::Vault,
            ViewId::Library,
            ViewId::Evidence,
            ViewId::Knowledge,
            ViewId::Artifacts,
            ViewId::Contacts,
            ViewId::Memory,
        ],
    ),
    (
        "  SYSTEM",
        &[ViewId::Models, ViewId::Monitor, ViewId::Activity],
    ),
];

enum RailEntry {
    Blank,
    Heading(&'static str),
    Item(ViewId),
    Rule,
    Hint(&'static str),
}

/// Single source of truth for rendered rail rows and mouse hit-map targets.
fn rail_layout(height: u16) -> Vec<RailEntry> {
    let mut entries = Vec::new();
    if height >= 28 {
        for (gi, &(heading, views)) in RAIL_GROUPS.iter().enumerate() {
            if gi > 0 {
                entries.push(RailEntry::Blank);
            }
            entries.push(RailEntry::Heading(heading));
            for &view in views {
                entries.push(RailEntry::Item(view));
            }
        }
        // Bottom-pin Settings with a crisp single horizontal rule above it.
        let footer_rows = 3usize; // rule + Settings + hint
        let used = entries.len();
        let target = height as usize;
        if target > used + footer_rows {
            let gap = target - used - footer_rows;
            for _ in 0..gap {
                entries.push(RailEntry::Blank);
            }
        } else {
            entries.push(RailEntry::Blank);
        }
        entries.push(RailEntry::Rule);
        entries.push(RailEntry::Item(ViewId::Settings));
        entries.push(RailEntry::Hint("  Ctrl+K all views"));
    } else {
        if height as usize > ViewId::RAIL_ORDER.len() {
            entries.push(RailEntry::Heading("  Views"));
        }
        for view in ViewId::RAIL_ORDER.iter().copied() {
            entries.push(RailEntry::Item(view));
        }
        if height >= 23 {
            entries.push(RailEntry::Blank);
            entries.push(RailEntry::Hint("  Ctrl+K all views"));
        }
    }
    entries
}

fn rail_group_layout(height: u16) -> Vec<(usize, ViewId)> {
    rail_layout(height)
        .into_iter()
        .enumerate()
        .filter_map(|(y, entry)| match entry {
            RailEntry::Item(view) => Some((y, view)),
            _ => None,
        })
        .collect()
}

/// Compute exact screen-space hit targets for mouse navigation.
/// Shares `rail_group_layout` with `render_rail` so clicks never drift.
pub fn compute_hit_map(area: Rect, state: &ShellState) -> LayoutHitMap {
    let mut hits = LayoutHitMap::default();
    if area.width < 80 || area.height < 24 {
        return hits;
    }
    let [_, _, body_area, _, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas::<5>(area);

    let main_outer = if body_area.width >= 96 {
        let rail_w: u16 = if state.rail_visible {
            RAIL_WIDTH.min(body_area.width)
        } else {
            0
        };
        let inspector_w: u16 = if state.inspector_visible {
            INSPECTOR_WIDTH.min(body_area.width)
        } else {
            0
        };
        let rules: u16 = u16::from(rail_w > 0) + u16::from(inspector_w > 0);
        let main_w = body_area
            .width
            .saturating_sub(rail_w)
            .saturating_sub(inspector_w)
            .saturating_sub(rules);
        let mut x = body_area.x;
        if rail_w > 0 {
            let rail_area = Rect {
                x,
                y: body_area.y,
                width: rail_w,
                height: body_area.height,
            };
            let inner_y = if rail_area.height > 1 {
                rail_area.y + 1
            } else {
                rail_area.y
            };
            let inner_h = rail_area.height.saturating_sub(u16::from(rail_area.height > 1));
            hits.rail_area = Some(rail_area);
            let rail_bottom = rail_area.y.saturating_add(rail_area.height);
            hits.rail_rows = rail_group_layout(inner_h)
                .into_iter()
                .map(|(offset, v)| (inner_y.saturating_add(offset as u16), v))
                .filter(|(y, _)| *y < rail_bottom)
                .collect();
            x = x.saturating_add(rail_w + 1);
        }
        let main_rect = Rect {
            x,
            y: body_area.y,
            width: main_w,
            height: body_area.height,
        };
        if inspector_w > 0 {
            let insp_x = x.saturating_add(main_w + 1);
            hits.inspector_area = Some(Rect {
                x: insp_x,
                y: body_area.y,
                width: inspector_w,
                height: body_area.height,
            });
        }
        main_rect
    } else {
        Rect {
            x: body_area.x,
            y: body_area.y.saturating_add(1),
            width: body_area.width,
            height: body_area.height.saturating_sub(1),
        }
    };
    hits.main_area = Some(main_outer);

    let pad_x: u16 = if main_outer.width >= 20 { 2 } else { 0 };
    let pad_y: u16 = if main_outer.height >= 8 { 1 } else { 0 };
    let padded = Rect {
        x: main_outer.x.saturating_add(pad_x),
        y: main_outer.y.saturating_add(pad_y),
        width: main_outer.width.saturating_sub(pad_x * 2),
        height: main_outer.height.saturating_sub(pad_y),
    };
    let always_box = padded.height >= 22 && padded.width >= 36;
    let show_compact =
        !always_box && (state.focus == FocusPane::Composer || !state.composer.is_empty());
    if always_box {
        let rows = Layout::vertical([Constraint::Fill(1), Constraint::Length(3)]).areas::<2>(padded);
        hits.composer_area = Some(rows[1]);
    } else if show_compact && padded.height >= 2 {
        let rows = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas::<2>(padded);
        hits.composer_area = Some(rows[1]);
    }
    hits
}

fn rail_heading_style(state: &ShellState) -> Style {
    let theme = &state.theme;
    if state.focus == FocusPane::Rail {
        theme
            .frame_style()
            .fg(theme.accent_text)
            .add_modifier(Modifier::BOLD)
    } else {
        theme
            .frame_style()
            .fg(theme.muted)
            .add_modifier(Modifier::BOLD)
    }
}

fn rail_lines(state: &ShellState, height: u16) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let max_cols = RAIL_WIDTH as usize;
    let bar = state.glyphs.active_bar();
    let heading_style = rail_heading_style(state);
    let sep = state.glyphs.h_rule.repeat(max_cols.saturating_sub(2));
    rail_layout(height)
        .into_iter()
        .map(|entry| match entry {
            RailEntry::Blank => Line::from(""),
            RailEntry::Heading(heading) => Line::from(Span::styled(heading.to_owned(), heading_style)),
            RailEntry::Item(view) => rail_row_line(state, view, max_cols, bar),
            RailEntry::Rule => Line::from(Span::styled(
                format!(" {sep}"),
                theme.frame_style().fg(theme.rule),
            )),
            RailEntry::Hint(hint) => Line::from(Span::styled(
                hint.to_owned(),
                theme.frame_style().fg(theme.muted),
            )),
        })
        .collect()
}

fn render_rail(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    frame.buffer_mut().set_style(area, state.theme.frame_style());
    let inner = if area.height > 1 {
        Rect { y: area.y + 1, height: area.height - 1, ..area }
    } else {
        area
    };
    render_lines(frame, inner, rail_lines(state, inner.height), state.theme.frame_style());
}

fn audit_label(snapshot: &StatusSnapshot) -> String {
    if snapshot.audit_tampered {
        "AUDIT TAMPERED".to_owned()
    } else if snapshot.audit_ok {
        "audit ok".to_owned()
    } else {
        "-".to_owned()
    }
}

fn snapshot_kv_lines(state: &ShellState) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let snapshot = &state.status;
    let (pending, strict) = pending_counts(state);
    let mut lines = vec![
        kv_line(
            theme,
            "model",
            snapshot
                .model_resident
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(
            theme,
            "VRAM",
            vram_label(snapshot).unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(theme, "net", clean(&snapshot.net_label)),
        kv_line(theme, "audit", audit_label(snapshot)),
        kv_line(
            theme,
            "pending",
            format!("{pending} pending ({strict} strict)"),
        ),
    ];
    if let Some(violation) = snapshot.policy_violation.as_deref() {
        lines.push(kv_line(theme, "policy", clean(violation)));
    }
    lines
}

fn vram_gauge_line(state: &ShellState) -> Line<'static> {
    let theme = &state.theme;
    let label = vram_label(&state.status).unwrap_or_else(|| "-".to_owned());
    let (filled, total) = match (state.status.vram_used_mb, state.status.vram_total_mb) {
        (Some(used), Some(cap)) if cap > 0 => {
            let ratio = (used as f64 / cap as f64).clamp(0.0, 1.0);
            ((ratio * 18.0).round() as usize, 18usize)
        }
        _ => (0, 18),
    };
    let fill_ch = state.glyphs.gauge_fill();
    let empty_ch = state.glyphs.gauge_empty();
    let ratio_pct = match (state.status.vram_used_mb, state.status.vram_total_mb) {
        (Some(u), Some(c)) if c > 0 => (u * 100) / c,
        _ => 0,
    };
    let bar_style = if ratio_pct >= 92 {
        theme.danger_style()
    } else if ratio_pct >= 80 {
        theme.warning_style()
    } else {
        theme.accent_style()
    };
    Line::from(vec![
        Span::styled(format!("{:<14}", "VRAM"), theme.secondary_style()),
        Span::styled(fill_ch.repeat(filled), bar_style),
        Span::styled(empty_ch.repeat(total.saturating_sub(filled)), theme.muted_style()),
        Span::styled(format!("  {label}"), theme.base_style()),
    ])
}

fn clip_kv_line(theme: &Theme, label: &str, value: String, max_cols: usize) -> Line<'static> {
    let val_budget = max_cols.saturating_sub(14);
    kv_line(theme, label, clip_width(&value, val_budget))
}

fn paired_kv_line(
    theme: &Theme,
    left: (&str, String, Style),
    right: (&str, String, Style),
    col_w: usize,
) -> Line<'static> {
    let label_w = 13usize;
    let val_w = col_w.saturating_sub(label_w + 2);
    let left_val = pad_to_width(&left.1, val_w);
    let right_val = clip_width(&right.1, val_w);
    Line::from(vec![
        Span::styled(format!("{:<label_w$}", left.0), theme.secondary_style()),
        Span::styled(left_val, left.2),
        Span::raw("  "),
        Span::styled(format!("{:<label_w$}", right.0), theme.secondary_style()),
        Span::styled(right_val, right.2),
    ])
}

fn cockpit_hero_line(
    state: &ShellState,
    pending: usize,
    strict: usize,
    hero_style: Style,
    audit_style: Style,
    max_cols: usize,
) -> Line<'static> {
    let theme = &state.theme;
    let snapshot = &state.status;
    let dot = state.glyphs.status_dot();
    let mid = state.glyphs.mid_dot();
    let mid_w = UnicodeWidthStr::width(mid);
    let net_clean = clean(&snapshot.net_label);
    let net_danger = is_violation_net(snapshot);
    let net_style = if net_danger {
        theme.danger_style().add_modifier(Modifier::BOLD)
    } else {
        theme.accent_style()
    };
    let pending_style = if strict > 0 {
        theme.warning_style()
    } else {
        theme.secondary_style()
    };
    let pending_label = format!("{pending} pending ({strict} strict)");
    let audit_text = audit_label(snapshot);
    let conn_label = format!("{dot} {}", connection_text(state));

    // When danger flags are active, surface them first so they are never clipped or buried.
    let mut parts: Vec<(String, Style)> = Vec::new();
    if net_danger {
        parts.push((net_clean.clone(), net_style));
    }
    if snapshot.audit_tampered {
        parts.push((audit_text.clone(), audit_style));
    }
    parts.push((conn_label, hero_style));
    if !net_danger {
        parts.push((net_clean, net_style));
    }
    if !snapshot.audit_tampered {
        parts.push((audit_text, audit_style));
    }
    parts.push((pending_label, pending_style));

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for (idx, (text, style)) in parts.into_iter().enumerate() {
        let sep_w = if idx > 0 { mid_w } else { 0 };
        let tw = UnicodeWidthStr::width(text.as_str());
        if used + sep_w + tw <= max_cols {
            if idx > 0 {
                spans.push(Span::styled(mid.to_owned(), theme.muted_style()));
                used += sep_w;
            }
            spans.push(Span::styled(text, style));
            used += tw;
        } else if idx == 0 {
            spans.push(Span::styled(clip_width(&text, max_cols), style));
            break;
        } else {
            // Skip trailing segment rather than clipping mid-word.
            break;
        }
    }
    Line::from(spans)
}

fn cockpit_quick_launch_line(state: &ShellState, max_cols: usize) -> Line<'static> {
    let theme = &state.theme;
    let items: &[(&str, &str)] = if max_cols >= 62 {
        &[
            (": ", "start task   "),
            ("g r ", "Coworkers   "),
            ("g v ", "Vault   "),
            ("g c ", "Code   "),
            ("r ", "refresh"),
        ]
    } else {
        &[
            (": ", "task  "),
            ("g r ", "Ring  "),
            ("g v ", "Vault  "),
            ("g c ", "Code  "),
            ("r ", "refresh"),
        ]
    };
    let mut spans = Vec::new();
    let mut used = 0usize;
    for &(key, label) in items {
        let iw = UnicodeWidthStr::width(key) + UnicodeWidthStr::width(label);
        if !spans.is_empty() && used + iw > max_cols {
            break;
        }
        spans.push(Span::styled(
            key.to_owned(),
            theme.accent_style().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(label.to_owned(), theme.muted_style()));
        used += iw;
    }
    Line::from(spans)
}

fn cockpit_lines(state: &ShellState, max_cols: usize, max_rows: usize) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let snapshot = &state.status;
    let (pending, strict) = pending_counts(state);
    let mode = snapshot
        .daemon_mode
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if state.base_url.is_some() && !state.dive_available {
                "remote".to_owned()
            } else {
                "loopback".to_owned()
            }
        });
    let rule = state.glyphs.h_rule.to_string().repeat(max_cols.clamp(1, 76));
    let hero_style = if matches!(state.connection, ConnectionState::Connected) {
        theme.success_style().add_modifier(Modifier::BOLD)
    } else {
        theme.warning_style().add_modifier(Modifier::BOLD)
    };
    let audit_style = if snapshot.audit_tampered {
        theme.danger_style().add_modifier(Modifier::BOLD)
    } else if snapshot.audit_ok {
        theme.success_style()
    } else {
        theme.muted_style()
    };
    let net_style = if is_violation_net(snapshot) {
        theme.danger_style().add_modifier(Modifier::BOLD)
    } else {
        theme.base_style()
    };
    let model_name = snapshot
        .model_resident
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let vram_text = vram_label(snapshot).unwrap_or_else(|| "-".to_owned());
    let gpu_queue_text = snapshot
        .gpu_queue_depth
        .map(|q| q.to_string())
        .unwrap_or_else(|| "-".to_owned());
    let base_url_text = state
        .base_url
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let instance_id_text = snapshot
        .instance_id
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let kb_mode_text = snapshot
        .kb_mode
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let sandbox_tier_text = snapshot
        .sandbox_tier
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let run_text = state
        .active_run_id
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());

    let extra_rows =
        usize::from(snapshot.policy_violation.is_some()) + usize::from(state.dry_run);
    let show_footer = max_rows >= 16;
    let footer_rows = usize::from(show_footer) * 2;
    let compact_vertical = max_rows <= 25;
    let two_col = compact_vertical && max_cols >= 72;

    // Budget header/KPI/spacer rows explicitly so Quick Launch never clips.
    let (show_brand_line, show_kpis, split_base_url, lush_spacers) = if two_col {
        // Core: hero(1) + RUNTIME hdr(1) + 3 runtime + SECURITY hdr(1) + 3 paired security = 9.
        let core = 9usize;
        let can_kpi_brand_split = 1 + 5 + core + 2 + extra_rows + footer_rows <= max_rows;
        let can_kpi_split = 5 + core + 2 + extra_rows + footer_rows <= max_rows;
        let can_kpi_paired = 5 + core + 1 + extra_rows + footer_rows <= max_rows;
        if can_kpi_brand_split {
            (true, true, true, false)
        } else if can_kpi_split {
            (false, true, true, false)
        } else if can_kpi_paired {
            (false, true, false, false)
        } else {
            let can_brand = 1 + 1 + core + 1 + extra_rows + footer_rows <= max_rows;
            let can_split = usize::from(can_brand) + 1 + core + 2 + extra_rows + footer_rows <= max_rows;
            (can_brand, false, can_split, false)
        }
    } else if compact_vertical {
        // Single-col compact: hero(1) + rule(1) + RUNTIME(1) + 4 + SECURITY(1) + 9 = 17.
        let can_brand = 1 + 17 + extra_rows + footer_rows <= max_rows;
        (can_brand, false, true, false)
    } else {
        let wm = wordmark_lines(state, max_cols, max_rows).len();
        let kpis = if max_cols >= 82 { 5 } else { 10 }; // 3-col = 1 card row; 2-col = 2 rows
        let body = wm + 1 + kpis + 1 + 4 + 1 + 9 + extra_rows + footer_rows;
        (false, max_cols >= 50, true, body + 2 <= max_rows)
    };

    let mut lines = Vec::new();
    // Show full/compact wordmark banner on lush viewports; single compact brand row when it fits.
    if !compact_vertical {
        lines.extend(wordmark_lines(state, max_cols, max_rows));
    } else if show_brand_line {
        lines.push(compact_brand_line(state, max_cols));
    }
    lines.push(cockpit_hero_line(
        state,
        pending,
        strict,
        hero_style,
        audit_style,
        max_cols,
    ));

    // Responsive 3/2/1-col rounded KPI cards strictly backed by live daemon data.
    if show_kpis {
        let cards = vec![
            KpiCard {
                label: "MODEL & VRAM".to_owned(),
                value: model_name.clone(),
                detail: vram_text.clone(),
                value_style: theme.accent_style().add_modifier(Modifier::BOLD),
            },
            KpiCard {
                label: "APPROVALS".to_owned(),
                value: format!("{pending} pending"),
                detail: format!("{strict} strict /send"),
                value_style: if strict > 0 {
                    theme.warning_style().add_modifier(Modifier::BOLD)
                } else {
                    theme.success_style()
                },
            },
            KpiCard {
                label: "SECURITY".to_owned(),
                value: audit_label(snapshot),
                detail: clean(&snapshot.net_label),
                value_style: audit_style,
            },
        ];
        lines.extend(render_kpi_cards(&cards, max_cols, state));
    } else {
        lines.push(Line::from(Span::styled(rule.clone(), theme.rule_style())));
    }

    let latency_text = state
        .last_poll_ms
        .map(|ms| format!("{ms}ms"))
        .unwrap_or_default();
    lines.push(section_header_line(
        state,
        "RUNTIME & GPU",
        &[mode.as_str(), vram_text.as_str(), latency_text.as_str()],
        max_cols,
    ));
    let col_w = max_cols / 2;
    if two_col {
        let base = theme.base_style();
        lines.push(paired_kv_line(
            theme,
            ("connection", connection_text(state), base),
            ("GPU queue", gpu_queue_text, base),
            col_w,
        ));
        lines.push(paired_kv_line(
            theme,
            ("model", model_name, base),
            ("mode", mode, base),
            col_w,
        ));
        lines.push(vram_gauge_line(state));
        lines.push(section_header_line(
            state,
            "SECURITY & ENVIRONMENT",
            &[
                snapshot.net_label.as_str(),
                snapshot.kb_mode.as_deref().unwrap_or(""),
            ],
            max_cols,
        ));
        lines.push(paired_kv_line(
            theme,
            (
                "audit",
                audit_label(snapshot),
                if snapshot.audit_tampered {
                    audit_style
                } else {
                    base
                },
            ),
            ("net", clean(&snapshot.net_label), net_style),
            col_w,
        ));
        lines.push(paired_kv_line(
            theme,
            ("approvals", format!("{pending} pending ({strict} strict)"), base),
            ("instance_id", instance_id_text, base),
            col_w,
        ));
        lines.push(paired_kv_line(
            theme,
            ("kb_mode", kb_mode_text, base),
            ("sandbox_tier", sandbox_tier_text, base),
            col_w,
        ));
        if split_base_url {
            lines.push(clip_kv_line(theme, "base_url", base_url_text, max_cols));
            lines.push(clip_kv_line(theme, "run", run_text, max_cols));
        } else {
            lines.push(paired_kv_line(
                theme,
                ("base_url", base_url_text, base),
                ("run", run_text, base),
                col_w,
            ));
        }
    } else if compact_vertical {
        // Reserve budget for policy/dry-run and Quick Launch; shed low-priority fields only if tight.
        let mut optional_runtime = vec![("GPU queue", gpu_queue_text)];
        let mut optional_sec = vec![
            ("mode", mode),
            ("base_url", base_url_text),
            ("run", run_text),
            ("instance_id", instance_id_text),
            ("kb_mode", kb_mode_text),
            ("sandbox_tier", sandbox_tier_text),
        ];
        let fixed_after = extra_rows + footer_rows;
        let max_optional = max_rows.saturating_sub(lines.len() + 3 + 4 + fixed_after);
        let mut keep_rt = optional_runtime.len();
        let mut keep_sec = optional_sec.len();
        while keep_rt + keep_sec > max_optional {
            if keep_sec > 0 {
                keep_sec -= 1;
            } else if keep_rt > 0 {
                keep_rt -= 1;
            } else {
                break;
            }
        }
        optional_runtime.truncate(keep_rt);
        optional_sec.truncate(keep_sec);

        lines.push(clip_kv_line(theme, "connection", connection_text(state), max_cols));
        lines.push(clip_kv_line(theme, "model", model_name, max_cols));
        lines.push(vram_gauge_line(state));
        for (label, value) in optional_runtime {
            lines.push(clip_kv_line(theme, label, value, max_cols));
        }
        lines.push(section_header_line(
            state,
            "SECURITY & ENVIRONMENT",
            &[
                snapshot.net_label.as_str(),
                snapshot.kb_mode.as_deref().unwrap_or(""),
            ],
            max_cols,
        ));
        lines.push(clip_kv_line(theme, "audit", audit_label(snapshot), max_cols));
        lines.push(clip_kv_line(theme, "net", clean(&snapshot.net_label), max_cols));
        lines.push(clip_kv_line(
            theme,
            "approvals",
            format!("{pending} pending ({strict} strict)"),
            max_cols,
        ));
        for (label, value) in optional_sec {
            lines.push(clip_kv_line(theme, label, value, max_cols));
        }
    } else {
        lines.push(clip_kv_line(theme, "connection", connection_text(state), max_cols));
        lines.push(clip_kv_line(theme, "model", model_name, max_cols));
        lines.push(vram_gauge_line(state));
        lines.push(clip_kv_line(theme, "GPU queue", gpu_queue_text, max_cols));
        if lush_spacers {
            lines.push(Line::from(""));
        }
        lines.push(section_header_line(
            state,
            "SECURITY & ENVIRONMENT",
            &[
                snapshot.net_label.as_str(),
                snapshot.kb_mode.as_deref().unwrap_or(""),
            ],
            max_cols,
        ));
        lines.push(clip_kv_line(theme, "audit", audit_label(snapshot), max_cols));
        lines.push(clip_kv_line(theme, "net", clean(&snapshot.net_label), max_cols));
        lines.push(clip_kv_line(
            theme,
            "approvals",
            format!("{pending} pending ({strict} strict)"),
            max_cols,
        ));
        lines.push(clip_kv_line(theme, "mode", mode, max_cols));
        lines.push(clip_kv_line(theme, "base_url", base_url_text, max_cols));
        lines.push(clip_kv_line(theme, "instance_id", instance_id_text, max_cols));
        lines.push(clip_kv_line(theme, "kb_mode", kb_mode_text, max_cols));
        lines.push(clip_kv_line(theme, "sandbox_tier", sandbox_tier_text, max_cols));
        lines.push(clip_kv_line(theme, "run", run_text, max_cols));
    }
    if let Some(violation) = snapshot.policy_violation.as_deref() {
        lines.push(clip_kv_line(theme, "policy", clean(violation), max_cols));
    }
    if state.dry_run {
        lines.push(Line::from(Span::styled(
            "[dry-run]".to_owned(),
            theme.accent_badge_style(),
        )));
    }
    if show_footer {
        if lush_spacers {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(rule, theme.rule_style())));
        lines.push(cockpit_quick_launch_line(state, max_cols));
    }
    lines
}

fn ring_item_style(state: &ShellState, kind: &str, is_gap: bool) -> Style {
    let theme = &state.theme;
    let lowered = kind.to_ascii_lowercase();
    if is_gap || matches!(lowered.as_str(), "gap" | "snapshot") {
        theme.warning_style()
    } else if matches!(lowered.as_str(), "error" | "failed" | "denied") {
        theme.danger_style()
    } else if matches!(lowered.as_str(), "done" | "completed") {
        theme.success_style()
    } else if matches!(
        lowered.as_str(),
        "token" | "thinking" | "step" | "running" | "agent_thought"
    ) {
        theme.accent_style()
    } else {
        theme.secondary_style()
    }
}

fn ring_item_glyph(state: &ShellState, kind: &str) -> String {
    let lowered = kind.to_ascii_lowercase();
    match lowered.as_str() {
        "done" | "completed" => state.glyphs.done.to_string(),
        "error" | "failed" => state.glyphs.failed.to_string(),
        "denied" => state.glyphs.denied.to_string(),
        "skipped" => state.glyphs.skipped.to_string(),
        "token" | "thinking" | "step" | "running" | "agent_thought" => {
            state.glyphs.running_frame(state.tick).to_string()
        }
        "gap" => state.glyphs.denied.to_string(),
        _ => state.glyphs.pending.to_string(),
    }
}

fn ring_marker_prefix(kind: &str, is_gap: bool, text: &str) -> &'static str {
    if kind.eq_ignore_ascii_case("gap") {
        "[GAP] "
    } else if kind.eq_ignore_ascii_case("snapshot") {
        "[SNAPSHOT] "
    } else if is_gap && text.to_ascii_lowercase().contains("restart") {
        "[INSTANCE RESET] "
    } else {
        ""
    }
}

fn ring_lines(state: &ShellState, max_item_rows: usize, max_cols: usize) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let run_label = state
        .active_run_id
        .as_deref()
        .map(clean)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let mut header_spans = vec![
        Span::styled("run: ".to_owned(), theme.secondary_style()),
        Span::raw(run_label),
    ];
    if state.dry_run {
        header_spans.push(Span::styled(
            " [dry-run]".to_owned(),
            theme.accent_badge_style(),
        ));
    }
    lines.push(Line::from(header_spans));
    if state.filter_active || !state.filter_query.trim().is_empty() {
        let filter_value = if state.filter_query.trim().is_empty() {
            "(typing)".to_owned()
        } else {
            clean(&state.filter_query)
        };
        lines.push(kv_line(theme, "filter", filter_value));
    }
    if state.is_empty_ring() {
        lines.push(Line::from(""));
        if max_cols >= 52 {
            let g = &state.glyphs;
            let card_w = max_cols.clamp(46, 68);
            let inner_w = card_w.saturating_sub(4);
            let border = theme.rule_style();
            let h = g.h_rule.repeat(card_w.saturating_sub(2));
            lines.push(Line::from(Span::styled(
                format!("{}{h}{}", g.round_tl(), g.round_tr()),
                border,
            )));
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", g.v_rule), border),
                Span::styled(
                    pad_to_width("No ring activity yet.", inner_w),
                    theme.accent_style().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {}", g.v_rule), border),
            ]));
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", g.v_rule), border),
                Span::styled(
                    pad_to_width(
                        "Run /ring <prompt> from the composer (:) or press Ctrl+K.",
                        inner_w,
                    ),
                    theme.muted_style(),
                ),
                Span::styled(format!(" {}", g.v_rule), border),
            ]));
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", g.v_rule), border),
                Span::styled(
                    pad_to_width(
                        "/dry on preview  |  g q Approvals  |  /help shortcuts",
                        inner_w,
                    ),
                    theme.secondary_style(),
                ),
                Span::styled(format!(" {}", g.v_rule), border),
            ]));
            lines.push(Line::from(Span::styled(
                format!("{}{h}{}", g.round_bl(), g.round_br()),
                border,
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "No ring activity yet.".to_owned(),
                theme.muted_style(),
            )));
            lines.push(Line::from(
                "Run /ring <prompt> from the composer (:) or press Ctrl+K.".to_owned(),
            ));
        }
        return lines;
    }

    let needle = clean(&state.filter_query).to_ascii_lowercase();
    let visible_indices: Vec<usize> = state
        .ring_feed
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            needle.is_empty()
                || clean(&item.text).to_ascii_lowercase().contains(&needle)
                || clean(&item.kind).to_ascii_lowercase().contains(&needle)
        })
        .map(|(index, _)| index)
        .collect();
    if visible_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no ring items match filter)".to_owned(),
            theme.muted_style(),
        )));
        return lines;
    }

    let end = visible_indices.len().saturating_sub(state.ring_scroll);
    let cols = max_cols.max(1);
    let mut rows_used = 0usize;
    let mut chosen: Vec<Line<'static>> = Vec::new();
    for &index in visible_indices[..end].iter().rev() {
        let item = &state.ring_feed[index];
        let seq = item
            .seq
            .map(|seq| seq.to_string())
            .unwrap_or_else(|| "-".to_owned());
        let kind = clean(&item.kind);
        let text = clean(&item.text);
        let prefix = ring_marker_prefix(&item.kind, item.is_gap, &item.text);
        let glyph = ring_item_glyph(state, &item.kind);
        let style = ring_item_style(state, &item.kind, item.is_gap);
        let rendered = format!("{seq} {glyph} {kind} {prefix}{text}");
        let visual_rows = UnicodeWidthStr::width(rendered.as_str()).max(1).div_ceil(cols);
        if !chosen.is_empty() && rows_used + visual_rows > max_item_rows {
            break;
        }
        rows_used += visual_rows;
        chosen.push(Line::from(Span::styled(rendered, style)));
        if rows_used >= max_item_rows {
            break;
        }
    }
    chosen.reverse();
    lines.extend(chosen);
    lines
}

fn approval_detail_lines(card: &BoundApprovalCard, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines = vec![
        kv_line(theme, "approval_id", clean(&card.approval_id)),
        kv_line(theme, "tool", clean(&card.tool)),
        kv_line(theme, "tier", card.tier.as_str().to_owned()),
        kv_line(theme, "risk", clean(&card.risk)),
        kv_line(theme, "summary", clean(&card.summary)),
    ];
    if card.policy_violations.is_empty() {
        lines.push(kv_line(theme, "policy", "none".to_owned()));
    } else {
        for violation in &card.policy_violations {
            lines.push(Line::from(Span::styled(
                format!("policy: {}", clean(violation)),
                theme.danger_style(),
            )));
        }
    }
    let is_strict_email = card.tier == ApprovalTier::Strict || card.is_email_send;
    if is_strict_email {
        lines.push(kv_line(
            theme,
            "from",
            card.from_addr
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ));
        let to_value = card
            .to_addrs
            .iter()
            .map(|addr| clean(addr))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(kv_line(
            theme,
            "to",
            if to_value.trim().is_empty() {
                "-".to_owned()
            } else {
                to_value
            },
        ));
        lines.push(kv_line(
            theme,
            "subject",
            card.subject
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ));
        if let Some(body) = card.body_preview.as_deref() {
            lines.push(kv_line(theme, "body", String::new()));
            for body_line in clean_lines(body).into_iter().take(6) {
                lines.push(Line::from(Span::styled(
                    format!("  {body_line}"),
                    theme.secondary_style(),
                )));
            }
        }
        let fingerprint = card
            .short_hash()
            .map(clean)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                card.draft_sha256.as_deref().map(|hash| {
                    let short: String = clean(hash).chars().take(16).collect();
                    format!("{short}...")
                })
            });
        if let Some(fingerprint) = fingerprint {
            lines.push(kv_line(theme, "sha256", fingerprint));
        }
        lines.push(Line::from(Span::styled(
            "Type /send to approve (Ctrl+Y disabled for strict email)".to_owned(),
            theme.warning_style(),
        )));
    } else {
        if let Some(secs) = card.confirm_deadline_secs {
            lines.push(kv_line(
                theme,
                "confirm",
                format!("expires in {secs}s (expiry denies)"),
            ));
        }
        lines.push(Line::from(Span::styled(
            "[Ctrl+Y] Allow focused   [Ctrl+N] Deny focused".to_owned(),
            theme.accent_style(),
        )));
    }
    lines
}

fn approvals_lines(state: &ShellState) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let binding = &state.approvals;
    if binding.cards.is_empty() {
        return vec![
            Line::from(Span::styled(
                "No pending approvals.".to_owned(),
                theme.muted_style(),
            )),
            Line::from("New approvals appear here without stealing focus."),
        ];
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, card) in binding.cards.iter().enumerate() {
        let is_focused = binding.focused_index == Some(index);
        let marker = if is_focused { ">" } else { " " };
        let text = format!(
            "{marker} {}. {} {} [{}] risk={}",
            index + 1,
            clean(&card.approval_id),
            clean(&card.tool),
            card.tier.as_str(),
            clean(&card.risk)
        );
        let style = if is_focused {
            theme.focus_style()
        } else if card.tier == ApprovalTier::Strict || card.is_email_send {
            theme.warning_style()
        } else {
            theme.secondary_style()
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    lines.push(Line::from(""));
    match binding.focused_card() {
        Some(card) => lines.extend(approval_detail_lines(card, theme)),
        None => lines.push(Line::from(Span::styled(
            "Focus a card with j/k before resolving.".to_owned(),
            theme.muted_style(),
        ))),
    }
    lines
}

fn connection_banner_lines(state: &ShellState) -> Vec<Line<'static>> {
    let theme = &state.theme;
    match &state.connection {
        ConnectionState::Loading => vec![Line::from(Span::styled(
            format!("{} Loading...", state.glyphs.running_frame(state.tick)),
            theme.accent_style(),
        ))],
        ConnectionState::Reconnecting {
            attempt,
            next_retry_ms,
            reason,
        } => vec![Line::from(Span::styled(
            format!(
                "Reconnecting (attempt {attempt}, retry in {next_retry_ms} ms): {}",
                clean(reason)
            ),
            theme.warning_style(),
        ))],
        ConnectionState::Disconnected { reason } => vec![Line::from(Span::styled(
            format!("Disconnected: {}", clean(reason)),
            theme.warning_style(),
        ))],
        ConnectionState::DaemonDown { reason } => vec![
            Line::from(Span::styled(
                format!("Daemon down: {}", clean(reason)),
                theme.danger_style(),
            )),
            Line::from("Start the daemon or reopen the TUI to retry."),
        ],
        ConnectionState::Stale { age_secs } => vec![Line::from(Span::styled(
            format!("stale {age_secs}s - showing last known status"),
            theme.warning_style(),
        ))],
        ConnectionState::Connected => Vec::new(),
    }
}

fn view_lines(state: &ShellState, max_item_rows: usize, max_cols: usize) -> Vec<Line<'static>> {
    use crate::tui::shell::views::{knowledge, ops, vault, workspace};
    let f = state.filter_query.as_str();
    let t = &state.theme;
    let g = &state.glyphs;
    let tick = state.tick;
    match state.active_view {
        ViewId::Cockpit => cockpit_lines(state, max_cols, max_item_rows),
        ViewId::Ring => ring_lines(state, max_item_rows, max_cols),
        ViewId::Approvals => approvals_lines(state),
        ViewId::Models => ops::render_models_lines(&state.views.ops, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Monitor => ops::render_monitor_lines(&state.views.ops, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Activity => ops::render_activity_lines(&state.views.ops, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Settings => ops::render_settings_lines(&state.views.ops, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Chat => knowledge::render_chat_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Code => knowledge::render_code_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Knowledge => knowledge::render_knowledge_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Library => knowledge::render_library_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Evidence => knowledge::render_evidence_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Artifacts => knowledge::render_artifacts_lines(&state.views.knowledge, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Vault => vault::render_vault_lines(&state.views.vault, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Inbox => workspace::render_inbox_lines(&state.views.workspace, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Mail => workspace::render_mail_lines(&state.views.workspace, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Routines => workspace::render_routines_lines(&state.views.workspace, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Contacts => workspace::render_contacts_lines(&state.views.workspace, t, g, max_item_rows, max_cols, f, tick),
        ViewId::Memory => workspace::render_memory_lines(&state.views.workspace, t, g, max_item_rows, max_cols, f, tick),
    }
}

fn render_slash_suggestions(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width < 8 || area.height == 0 {
        return;
    }
    let suggestions = state.slash_suggestions();
    if suggestions.is_empty() {
        return;
    }
    let theme = &state.theme;
    let mid = state.glyphs.mid_dot();
    let mut spans = vec![Span::styled(" ", theme.surface_style())];
    for (i, (cmd, desc)) in suggestions.iter().take(4).enumerate() {
        if i > 0 {
            spans.push(Span::styled(mid.to_owned(), theme.surface_style().fg(theme.muted)));
        }
        spans.push(Span::styled(
            cmd.trim_end().to_owned(),
            theme.surface_style().fg(theme.accent_text).add_modifier(Modifier::BOLD),
        ));
        if suggestions.len() <= 2 {
            spans.push(Span::styled(
                format!(" {desc}"),
                theme.surface_style().fg(theme.muted),
            ));
        }
    }
    if suggestions.iter().any(|(c, _)| c.trim_end() != "/send") {
        spans.push(Span::styled(
            format!("{mid}Tab complete"),
            theme.surface_style().fg(theme.muted),
        ));
    }
    frame.buffer_mut().set_style(area, theme.surface_style());
    frame.render_widget(Paragraph::new(Line::from(spans)).style(theme.surface_style()), area);
}

fn composer_display_with_cursor(state: &ShellState) -> (String, usize) {
    let raw = &state.composer;
    let mut cursor = state.composer_cursor.min(raw.len());
    while cursor > 0 && !raw.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let before = clean(&raw[..cursor]);
    let after = clean(&raw[cursor..]);
    let caret = if state.focus == FocusPane::Composer {
        "_"
    } else {
        ""
    };
    let cursor_col = UnicodeWidthStr::width(before.as_str()) + caret.len();
    (format!("{before}{caret}{after}"), cursor_col)
}

fn clip_around_cursor(display: &str, cursor_col: usize, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    let total_w = UnicodeWidthStr::width(display);
    if total_w <= budget {
        return pad_to_width(display, budget);
    }
    let start_col = cursor_col.saturating_sub(budget.saturating_sub(1));
    let mut col = 0usize;
    let mut used = 0usize;
    let mut out = String::new();
    for ch in display.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if col + cw <= start_col {
            col += cw;
            continue;
        }
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
        col += cw;
    }
    pad_to_width(&out, budget)
}

fn render_composer_box(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width < 8 || area.height == 0 {
        return;
    }
    let g = &state.glyphs;
    let theme = &state.theme;
    let focused = state.focus == FocusPane::Composer;
    let border_style = if focused {
        theme.accent_style()
    } else {
        theme.rule_style()
    };

    if area.height < 3 {
        let prefix = if state.dry_run { "[dry] :" } else { ":" };
        let (display, cursor_col) = composer_display_with_cursor(state);
        let budget = (area.width as usize).saturating_sub(prefix.len());
        let clipped = clip_around_cursor(&display, cursor_col, budget);
        frame.render_widget(
            Paragraph::new(format!("{prefix}{clipped}"))
                .style(if focused { theme.accent_style() } else { theme.muted_style() }),
            area,
        );
        return;
    }

    let w = area.width as usize;
    let inner_w = w.saturating_sub(4);

    // Top border with subtle mode & hint label
    let title = if focused {
        if state.dry_run {
            " Composer [dry-run] · Enter run · Esc back "
        } else {
            " Composer · Enter run · Esc back "
        }
    } else if state.dry_run {
        " Prompt [dry-run] · : to focus "
    } else {
        " Prompt · : to focus "
    };
    let title_clean = if g.unicode {
        title.to_owned()
    } else {
        title.replace('·', "|")
    };
    let title_clipped = clip_width(&title_clean, w.saturating_sub(4));
    let title_w = UnicodeWidthStr::width(title_clipped.as_str());
    let fill_after = w.saturating_sub(3 + title_w);
    let top_line = Line::from(vec![
        Span::styled(format!("{}{}", g.round_tl(), g.h_rule), border_style),
        Span::styled(
            title_clipped,
            if focused {
                theme.accent_style().add_modifier(Modifier::BOLD)
            } else {
                theme.muted_style()
            },
        ),
        Span::styled(
            format!("{}{}", g.h_rule.repeat(fill_after), g.round_tr()),
            border_style,
        ),
    ]);

    // Middle input row
    let prompt_icon = g.prompt_glyph();
    let body_spans = if state.composer.is_empty() && !focused {
        vec![
            Span::styled(format!("{} ", g.v_rule), border_style),
            Span::styled(format!("{prompt_icon} "), theme.muted_style()),
            Span::styled(
                pad_to_width(
                    "Ask Coworkers, /ring <task>, or Ctrl+K for commands",
                    inner_w.saturating_sub(2),
                ),
                theme.muted_style(),
            ),
            Span::styled(format!(" {}", g.v_rule), border_style),
        ]
    } else {
        let (display, cursor_col) = composer_display_with_cursor(state);
        let budget = inner_w.saturating_sub(2);
        let clipped = clip_around_cursor(&display, cursor_col, budget);
        vec![
            Span::styled(format!("{} ", g.v_rule), border_style),
            Span::styled(
                format!("{prompt_icon} "),
                if focused {
                    theme.accent_style().add_modifier(Modifier::BOLD)
                } else {
                    theme.secondary_style()
                },
            ),
            Span::styled(clipped, theme.base_style()),
            Span::styled(format!(" {}", g.v_rule), border_style),
        ]
    };

    // Bottom border
    let bot_line = Line::from(Span::styled(
        format!(
            "{}{}{}",
            g.round_bl(),
            g.h_rule.repeat(w.saturating_sub(2)),
            g.round_br()
        ),
        border_style,
    ));

    frame.render_widget(
        Paragraph::new(vec![top_line, Line::from(body_spans), bot_line]).style(theme.base_style()),
        area,
    );
}

fn render_main(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.buffer_mut().set_style(area, state.theme.base_style());
    let pad_x: u16 = if area.width >= 20 { 2 } else { 0 };
    let pad_y: u16 = if area.height >= 8 { 1 } else { 0 };
    let padded = Rect {
        x: area.x.saturating_add(pad_x),
        y: area.y.saturating_add(pad_y),
        width: area.width.saturating_sub(pad_x * 2),
        height: area.height.saturating_sub(pad_y),
    };
    let area = padded;
    let show_slash_bar = state.focus == FocusPane::Composer
        && state.composer.trim_start().starts_with('/')
        && !state.slash_suggestions().is_empty()
        && area.height >= 6;
    let always_box = area.height >= 22 && area.width >= 36;
    let show_compact_composer =
        !always_box && (state.focus == FocusPane::Composer || !state.composer.is_empty());
    let (content_area, slash_area, composer_area) = if always_box && show_slash_bar {
        let rows = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas::<3>(area);
        (rows[0], Some(rows[1]), Some(rows[2]))
    } else if always_box {
        let rows = Layout::vertical([Constraint::Fill(1), Constraint::Length(3)]).areas::<2>(area);
        (rows[0], None, Some(rows[1]))
    } else if show_compact_composer && show_slash_bar && area.height >= 3 {
        let rows = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas::<3>(area);
        (rows[0], Some(rows[1]), Some(rows[2]))
    } else if show_compact_composer && area.height >= 2 {
        let rows = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas::<2>(area);
        (rows[0], None, Some(rows[1]))
    } else {
        (area, None, None)
    };

    let theme = &state.theme;
    let mut title_spans: Vec<Span<'static>> = Vec::new();
    match &state.connection {
        ConnectionState::Stale { age_secs } => title_spans.push(Span::styled(
            format!("stale {age_secs}s "),
            theme.warning_style(),
        )),
        ConnectionState::Reconnecting { .. } => {
            title_spans.push(Span::styled("reconnecting ".to_owned(), theme.warning_style()))
        }
        ConnectionState::DaemonDown { .. } => {
            title_spans.push(Span::styled("daemon-down ".to_owned(), theme.danger_style()))
        }
        ConnectionState::Loading => title_spans.push(Span::styled(
            format!("{} ", state.glyphs.running_frame(state.tick)),
            theme.accent_style(),
        )),
        _ => {}
    }
    if !state.filter_query.trim().is_empty() && state.active_view == ViewId::Ring {
        title_spans.push(Span::styled(
            format!("filter: {}", clean(&state.filter_query)),
            theme.muted_style(),
        ));
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    if !title_spans.is_empty() {
        lines.push(Line::from(title_spans));
    }
    if let Some((banner, is_error)) = banner_text(state) {
        if !banner.trim().is_empty() {
            let style = if is_error {
                theme.danger_style()
            } else {
                theme.warning_style()
            };
            lines.push(Line::from(Span::styled(clean(banner), style)));
        }
    }
    lines.extend(connection_banner_lines(state));
    let header_rows = lines.len();
    let max_item_rows = (content_area.height as usize).saturating_sub(header_rows + 1);
    lines.extend(view_lines(state, max_item_rows, content_area.width as usize));
    render_lines(frame, content_area, lines, theme.base_style());

    if let Some(slash_rect) = slash_area {
        render_slash_suggestions(frame, state, slash_rect);
    }
    if let Some(composer_rect) = composer_area {
        render_composer_box(frame, state, composer_rect);
    }
}

fn inspector_lines(state: &ShellState) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let mut lines = vec![
        kv_line(theme, "connection", connection_text(state)),
        kv_line(
            theme,
            "run",
            state
                .active_run_id
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(theme, "dry-run", state.dry_run.to_string()),
        kv_line(theme, "ring items", state.ring_feed.len().to_string()),
        kv_line(
            theme,
            "filter",
            if state.filter_query.trim().is_empty() {
                "-".to_owned()
            } else {
                clean(&state.filter_query)
            },
        ),
    ];
    lines.extend(snapshot_kv_lines(state));
    match state.approvals.focused_card() {
        Some(card) => {
            lines.push(kv_line(theme, "approval", clean(&card.approval_id)));
            lines.push(kv_line(
                theme,
                "tier",
                format!("{} {}", clean(&card.tool), card.tier.as_str()),
            ));
            if let Some(hash) = card.short_hash() {
                lines.push(kv_line(theme, "sha256", clean(hash)));
            }
        }
        None => lines.push(kv_line(theme, "approval", "none focused".to_owned())),
    }
    if let Some((banner, _)) = banner_text(state).filter(|(text, _)| !text.trim().is_empty()) {
        lines.push(kv_line(theme, "banner", clean(banner)));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "F2 inspector  F3 rail  ? help".to_owned(),
        theme.muted_style(),
    )));
    lines
}

fn render_inspector(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame
        .buffer_mut()
        .set_style(area, state.theme.surface_style());
    let pad_x: u16 = if area.width >= 12 { 1 } else { 0 };
    let pad_y: u16 = if area.height >= 6 { 1 } else { 0 };
    let inner = Rect {
        x: area.x.saturating_add(pad_x),
        y: area.y.saturating_add(pad_y),
        width: area.width.saturating_sub(pad_x * 2),
        height: area.height.saturating_sub(pad_y),
    };
    let title_style = if state.focus == FocusPane::Inspector {
        state.theme.focus_style()
    } else {
        state.theme.accent_style().add_modifier(Modifier::BOLD)
    };
    let rule = state
        .glyphs
        .h_rule
        .to_string()
        .repeat((inner.width as usize).min(36));
    let mut lines = vec![
        Line::from(Span::styled("INSPECTOR".to_owned(), title_style)),
        Line::from(Span::styled(rule, state.theme.rule_style())),
    ];
    lines.extend(inspector_lines(state));
    render_lines(frame, inner, lines, state.theme.surface_style());
}

fn render_wide_or_standard(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    let rail_w: u16 = if state.rail_visible {
        RAIL_WIDTH.min(area.width)
    } else {
        0
    };
    let inspector_w: u16 = if state.inspector_visible {
        INSPECTOR_WIDTH.min(area.width)
    } else {
        0
    };
    let rules: u16 = u16::from(rail_w > 0) + u16::from(inspector_w > 0);
    let main_w = area
        .width
        .saturating_sub(rail_w)
        .saturating_sub(inspector_w)
        .saturating_sub(rules);

    let mut x = area.x;
    if rail_w > 0 {
        let rail_area = Rect { x, y: area.y, width: rail_w, height: area.height };
        render_rail(frame, state, rail_area);
        x = x.saturating_add(rail_w);
        draw_v_rule(frame, x, area, state);
        x = x.saturating_add(1);
    }
    let main_area = Rect { x, y: area.y, width: main_w, height: area.height };
    render_main(frame, state, main_area);
    x = x.saturating_add(main_w);
    if inspector_w > 0 {
        draw_v_rule(frame, x, area, state);
        x = x.saturating_add(1);
        let inspector_area = Rect {
            x,
            y: area.y,
            width: inspector_w,
            height: area.height,
        };
        render_inspector(frame, state, inspector_area);
    }
}

fn render_compact(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.height == 0 {
        return;
    }
    let breadcrumb_area = Rect { x: area.x, y: area.y, width: area.width, height: 1 };
    let sep = if state.glyphs.unicode { " › " } else { " / " };
    let breadcrumb = format!(
        " Views{sep}{}  (Ctrl+K / g {})",
        clean(state.active_view.label()),
        state.active_view.g_chord()
    );
    frame.render_widget(
        Paragraph::new(clean(&breadcrumb))
            .style(state.theme.frame_style().fg(state.theme.muted))
            .wrap(Wrap { trim: false }),
        breadcrumb_area,
    );
    let main_area = Rect {
        x: area.x,
        y: area.y.saturating_add(1),
        width: area.width,
        height: area.height.saturating_sub(1),
    };
    render_main(frame, state, main_area);

    if state.inspector_visible && area.width > INSPECTOR_WIDTH + 1 {
        let inspector_area = Rect {
            x: area.x.saturating_add(area.width.saturating_sub(INSPECTOR_WIDTH)),
            y: area.y,
            width: INSPECTOR_WIDTH,
            height: area.height,
        };
        frame.render_widget(Clear, inspector_area);
        draw_v_rule(frame, inspector_area.x, inspector_area, state);
        let inner = Rect {
            x: inspector_area.x.saturating_add(1),
            y: inspector_area.y,
            width: inspector_area.width.saturating_sub(1),
            height: inspector_area.height,
        };
        render_inspector(frame, state, inner);
    }
}

fn render_body(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width >= 96 {
        render_wide_or_standard(frame, state, area);
    } else {
        render_compact(frame, state, area);
    }
}

fn modal_area(area: Rect, desired_w: u16, desired_h: u16) -> Rect {
    let width = desired_w.min(area.width.saturating_sub(2)).max(1);
    let height = desired_h.min(area.height.saturating_sub(2)).max(1);
    Rect {
        x: area.x.saturating_add(area.width.saturating_sub(width) / 2),
        y: area.y.saturating_add(area.height.saturating_sub(height) / 2),
        width,
        height,
    }
}

const ASCII_BORDER: ratatui::symbols::border::Set = ratatui::symbols::border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

fn modal_block<'a>(title: &'a str, state: &ShellState) -> Block<'a> {
    let block = Block::bordered()
        .title(title.to_owned())
        .title_style(state.theme.accent_style())
        .border_style(state.theme.rule_style())
        .style(state.theme.surface_style());
    if state.glyphs.unicode {
        block.border_type(BorderType::Rounded)
    } else {
        block.border_set(ASCII_BORDER)
    }
}

fn render_palette_modal(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if !state.palette.open {
        return;
    }
    let palette = &state.palette;
    let modal = modal_area(area, 84, 20);
    frame.render_widget(Clear, modal);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            format!("> {}_", clean(&palette.query)),
            state.theme.accent_style(),
        )),
        Line::from(""),
    ];
    let filtered = palette.filtered();
    if filtered.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no matches)".to_owned(),
            state.theme.muted_style(),
        )));
    }
    for (index, item) in filtered.iter().enumerate() {
        let selected = index == palette.selected_index;
        let marker = if selected { ">" } else { " " };
        let hint = item
            .shortcut
            .as_deref()
            .map(clean)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| clean(&item.category));
        let text = format!("{marker} {}  {hint}", clean(&item.label));
        let style = if selected {
            state.theme.focus_style()
        } else {
            state.theme.secondary_style()
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter select | Esc close | type to filter".to_owned(),
        state.theme.muted_style(),
    )));
    let paragraph = Paragraph::new(lines)
        .block(modal_block(" Command Palette (Ctrl+K) ", state))
        .style(state.theme.surface_style())
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, modal);
}

fn render_help_modal(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if !state.help_open {
        return;
    }
    let modal = modal_area(area, 76, 22);
    frame.render_widget(Clear, modal);
    let help_lines: Vec<Line<'static>> = [
        "Ctrl+K            Command Palette (ranked fuzzy search)",
        "F2 / \\  |  F3     Toggle Inspector  |  Toggle Nav Rail",
        "F4                Dive HUD (loopback only)",
        "Alt+1..0 / g <x>  Jump to view (Alt or SSH-safe chord)",
        "Tab / Shift+Tab   Cycle focus (or autocomplete /command)",
        "j/k PgUp/PgDn     Move in list / scroll Ring / Nav Rail",
        "Home / End        Jump to start or end",
        "h/l or [ / ]      Switch Vault sub-tabs",
        "Enter / Space     Toggle selected option in Settings",
        "/  |  r           Filter Ring feed  |  Refresh status",
        ":                 Composer (Up/Down history, Ctrl+A/E/U/W)",
        "Mouse click/wheel Jump rail, focus pane, scroll feed",
        "Ctrl+Y / Ctrl+N   Allow / deny focused approval card",
        "/send             Approve focused strict email (typed)",
        "Ctrl+X            Cancel active Ring run",
        "Esc Esc           Dive emergency stop (Dive active)",
        "?  |  Ctrl+C/Q    This help sheet  |  Quit",
    ]
    .iter()
    .map(|line| {
        Line::from(Span::styled(
            (*line).to_owned(),
            state.theme.secondary_style(),
        ))
    })
    .collect();
    let paragraph = Paragraph::new(help_lines)
        .block(modal_block(" Help (?) ", state))
        .style(state.theme.surface_style())
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, modal);
}

fn render_dive_modal(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if !state.dive_hud_open {
        return;
    }
    let modal = modal_area(area, 64, 12);
    frame.render_widget(Clear, modal);
    let lines: Vec<Line<'static>> = if !state.dive_available {
        vec![
            Line::from(Span::styled(
                "unavailable (loopback-only)".to_owned(),
                state.theme.warning_style(),
            )),
            Line::from("Remote --url connections cannot use Dive."),
        ]
    } else if state.dive_active {
        vec![
            Line::from(Span::styled(
                "Dive active".to_owned(),
                state.theme.danger_style(),
            )),
            Line::from("Emergency stop: Esc Esc"),
            Line::from("F4 closes this HUD."),
        ]
    } else {
        vec![
            Line::from("Dive inactive"),
            Line::from("Loopback owner session."),
            Line::from("Esc Esc emergency stop is armed only while Dive is active."),
        ]
    };
    let paragraph = Paragraph::new(lines)
        .block(modal_block(" Dive HUD (F4) ", state))
        .style(state.theme.surface_style())
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, modal);
}

fn render_modals(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if state.palette.open {
        render_palette_modal(frame, state, area);
    } else if state.help_open {
        render_help_modal(frame, state, area);
    } else if state.dive_hud_open {
        render_dive_modal(frame, state, area);
    }
}

/// Render the full Phase 2 shell into `frame` from `state`.
pub fn render_shell(frame: &mut Frame<'_>, state: &ShellState) {
    let area = frame.area();
    frame.buffer_mut().set_style(area, state.theme.base_style());
    if area.width < 80 || area.height < 24 {
        render_too_small(frame, state, area);
        return;
    }
    let [top_area, top_rule, body_area, rule_area, status_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas::<5>(area);
    render_top_chrome(frame, state, top_area);
    draw_h_rule(frame, top_rule, state);
    render_body(frame, state, body_area);
    draw_h_rule(frame, rule_area, state);
    render_status_bar(frame, state, status_area);
    render_modals(frame, state, area);
}
