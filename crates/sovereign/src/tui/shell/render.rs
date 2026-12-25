//! Phase 2 shell rendering: single-rule three-pane layout, status bar,
//! Cockpit/Ring/Approvals views, placeholder views, and modals.
//!
//! Pane separation uses ONE vertical rule column between panes and ONE
//! horizontal rule above the status bar. No nested bordered boxes are used
//! for panes; only modals get a single bordered block (after `Clear`).
//! Every daemon-supplied string is sanitized before it reaches the buffer.

use super::approval_card::{ApprovalTier, BoundApprovalCard};
use super::state::{ConnectionState, FocusPane, ShellState, StatusSnapshot, ViewId};
use super::theme::Theme;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

const RAIL_WIDTH: u16 = 20;
const INSPECTOR_WIDTH: u16 = 38;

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
fn bar_segments(state: &ShellState) -> Vec<String> {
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
    segments.push("Ctrl+K ?".to_owned());
    segments
}

/// Build the one-line status bar, dropping the lowest-priority segments
/// (6, then 5, ...) until the text fits `width`. Segment 1
/// (`VIOLATION` / `AUDIT TAMPERED`) is kept intact always.
pub fn build_status_bar_text(state: &ShellState, width: usize) -> String {
    let segments = bar_segments(state);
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
    let bar_bg = if danger_segment(state).is_some() {
        state.theme.danger_style()
    } else {
        state.theme.surface_style()
    };
    frame.buffer_mut().set_style(area, bar_bg);
    let inner_w = (area.width as usize).saturating_sub(2);
    let text = build_status_bar_text(state, inner_w);
    let dot_style = if danger_segment(state).is_some() {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else if matches!(state.connection, ConnectionState::Connected) {
        state.theme.success_style()
    } else {
        state.theme.warning_style()
    };
    let dot = if state.glyphs.unicode { "● " } else { "* " };
    let text_style = if danger_segment(state).is_some() {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else {
        state.theme.surface_style().fg(state.theme.text_2)
    };
    let line = Line::from(vec![
        Span::styled(format!(" {dot}"), dot_style),
        Span::styled(text, text_style),
    ]);
    let right_hints = "Ctrl+K Palette  F2 Inspector  F3 Rail  ? Help";
    let used = 1 + 2 + UnicodeWidthStr::width(build_status_bar_text(state, inner_w).as_str());
    let hints_w = UnicodeWidthStr::width(right_hints);
    if (area.width as usize) > used + hints_w + 4 {
        let pad = (area.width as usize).saturating_sub(used + hints_w + 1);
        let full = Line::from(vec![
            Span::styled(format!(" {dot}"), dot_style),
            Span::styled(build_status_bar_text(state, inner_w), text_style),
            Span::styled(" ".repeat(pad), bar_bg),
            Span::styled(right_hints.to_owned(), state.theme.surface_style().fg(state.theme.muted)),
        ]);
        frame.render_widget(Paragraph::new(full).style(bar_bg), area);
    } else {
        frame.render_widget(Paragraph::new(line).style(bar_bg), area);
    }
}

fn render_top_chrome(frame: &mut Frame<'_>, state: &ShellState, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let bg = state.theme.surface_style();
    frame.buffer_mut().set_style(area, bg);
    let accent_bar = if state.glyphs.unicode { "▌" } else { "|" };
    let sep = if state.glyphs.unicode { " › " } else { " / " };
    let mut left_spans = vec![
        Span::styled(format!(" {accent_bar} "), state.theme.surface_style().fg(state.theme.accent_text).add_modifier(Modifier::BOLD)),
        Span::styled("MAOS Sovereign", state.theme.surface_style().fg(state.theme.text).add_modifier(Modifier::BOLD)),
        Span::styled(sep.to_owned(), state.theme.surface_style().fg(state.theme.muted)),
        Span::styled(clean(state.active_view.label()), state.theme.surface_style().fg(state.theme.accent_text).add_modifier(Modifier::BOLD)),
    ];
    if state.dry_run {
        left_spans.push(Span::styled("  [dry-run]", state.theme.surface_style().fg(state.theme.warning).add_modifier(Modifier::BOLD)));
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
    let right = format!(
        "{}  {}  {} ",
        connection_text(state),
        if is_violation_net(&state.status) { "VIOLATION".to_owned() } else { clean(&state.status.net_label) },
        vram_label(&state.status).unwrap_or_default()
    );
    let left_w: usize = left_spans.iter().map(|s| UnicodeWidthStr::width(s.content.as_ref())).sum();
    let right_w = UnicodeWidthStr::width(right.as_str());
    let right_style = if is_violation_net(&state.status) || state.status.audit_tampered {
        state.theme.danger_style().add_modifier(Modifier::BOLD)
    } else if matches!(state.connection, ConnectionState::Connected) {
        state.theme.surface_style().fg(state.theme.success)
    } else {
        state.theme.surface_style().fg(state.theme.warning)
    };
    if (area.width as usize) > left_w + right_w + 2 {
        let pad = (area.width as usize).saturating_sub(left_w + right_w);
        left_spans.push(Span::styled(" ".repeat(pad), bg));
        left_spans.push(Span::styled(right, right_style));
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
    pending: usize,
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
        theme.raised_style().fg(theme.accent_text).add_modifier(Modifier::BOLD)
    } else {
        row_style
    };
    if view == ViewId::Approvals && pending > 0 {
        let badge = format!("{}{pending} ", state.glyphs.badge);
        let badge_w = UnicodeWidthStr::width(badge.as_str());
        let prefix_budget = max_cols.saturating_sub(badge_w + 4);
        let label = clip_width(&clean(view.label()), prefix_budget);
        let prefix = format!(" {label}");
        let pad = max_cols.saturating_sub(2 + UnicodeWidthStr::width(prefix.as_str()) + badge_w);
        Line::from(vec![
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(format!("{prefix}{}", " ".repeat(pad)), row_style),
            Span::styled(badge, theme.accent_badge_style()),
        ])
    } else {
        let chord = format!("{}  ", view.g_chord());
        let chord_w = UnicodeWidthStr::width(chord.as_str());
        let label_budget = max_cols.saturating_sub(chord_w + 4);
        let label = clip_width(&clean(view.label()), label_budget);
        let prefix = format!(" {label}");
        let pad = max_cols.saturating_sub(2 + UnicodeWidthStr::width(prefix.as_str()) + chord_w);
        let chord_style = if active {
            theme.raised_style().fg(theme.accent_text)
        } else {
            theme.frame_style().fg(theme.muted)
        };
        Line::from(vec![
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(format!("{prefix}{}", " ".repeat(pad)), row_style),
            Span::styled(chord, chord_style),
        ])
    }
}

fn rail_lines(state: &ShellState, height: u16) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let (pending, _) = pending_counts(state);
    let max_cols = RAIL_WIDTH as usize;
    let bar = if state.glyphs.unicode { "▌" } else { ">" };
    let mut lines: Vec<Line<'static>> = Vec::new();
    if height >= 28 {
        let groups: &[(&str, &[ViewId])] = &[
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
                &[
                    ViewId::Models,
                    ViewId::Monitor,
                    ViewId::Activity,
                    ViewId::Settings,
                ],
            ),
        ];
        for (gi, (heading, views)) in groups.iter().enumerate() {
            if gi > 0 {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(
                (*heading).to_owned(),
                theme.frame_style().fg(theme.muted).add_modifier(Modifier::BOLD),
            )));
            for &view in *views {
                lines.push(rail_row_line(state, view, pending, max_cols, bar));
            }
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  Ctrl+K all views".to_owned(),
            theme.frame_style().fg(theme.muted),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "  Views".to_owned(),
            theme.frame_style().fg(theme.muted).add_modifier(Modifier::BOLD),
        )));
        for view in ViewId::RAIL_ORDER.iter().copied() {
            lines.push(rail_row_line(state, view, pending, max_cols, bar));
        }
        if height >= 23 {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "  Ctrl+K all views".to_owned(),
                theme.frame_style().fg(theme.muted),
            )));
        }
    }
    lines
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
    let (fill_ch, empty_ch) = if state.glyphs.unicode { ("█", "░") } else { ("#", ".") };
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

fn cockpit_lines(state: &ShellState, max_cols: usize) -> Vec<Line<'static>> {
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
    let rule = state.glyphs.h_rule.to_string().repeat(max_cols.clamp(24, 76));
    let dot = if state.glyphs.unicode { "●" } else { "*" };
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
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{dot} {}", connection_text(state)), hero_style),
            Span::styled("   |   ", theme.muted_style()),
            Span::styled(clean(&snapshot.net_label), theme.accent_style()),
            Span::styled("   |   ", theme.muted_style()),
            Span::styled(audit_label(snapshot), audit_style),
            Span::styled("   |   ", theme.muted_style()),
            Span::styled(
                format!("{pending} pending ({strict} strict)"),
                if strict > 0 { theme.warning_style() } else { theme.secondary_style() },
            ),
        ]),
        Line::from(Span::styled(rule.clone(), theme.rule_style())),
        Line::from(Span::styled(
            "RUNTIME & GPU".to_owned(),
            theme.accent_style().add_modifier(Modifier::BOLD),
        )),
        kv_line(theme, "connection", connection_text(state)),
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
        vram_gauge_line(state),
        kv_line(
            theme,
            "GPU queue",
            snapshot
                .gpu_queue_depth
                .map(|q| q.to_string())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        Line::from(""),
        Line::from(Span::styled(
            "SECURITY & ENVIRONMENT".to_owned(),
            theme.accent_style().add_modifier(Modifier::BOLD),
        )),
        kv_line(theme, "audit", audit_label(snapshot)),
        kv_line(theme, "net", clean(&snapshot.net_label)),
        kv_line(
            theme,
            "approvals",
            format!("{pending} pending ({strict} strict)"),
        ),
        kv_line(theme, "mode", mode),
        kv_line(
            theme,
            "base_url",
            state
                .base_url
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(
            theme,
            "instance_id",
            snapshot
                .instance_id
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(
            theme,
            "kb_mode",
            snapshot
                .kb_mode
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        kv_line(
            theme,
            "sandbox_tier",
            snapshot
                .sandbox_tier
                .as_deref()
                .map(clean)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "-".to_owned()),
        ),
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
    ];
    if let Some(violation) = snapshot.policy_violation.as_deref() {
        lines.push(kv_line(theme, "policy", clean(violation)));
    }
    if state.dry_run {
        lines.push(Line::from(Span::styled(
            "[dry-run]".to_owned(),
            theme.accent_badge_style(),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(rule, theme.rule_style())));
    lines.push(Line::from(vec![
        Span::styled(": ", theme.accent_style().add_modifier(Modifier::BOLD)),
        Span::styled("start task   ", theme.muted_style()),
        Span::styled("g r ", theme.accent_style()),
        Span::styled("Coworkers   ", theme.muted_style()),
        Span::styled("g v ", theme.accent_style()),
        Span::styled("Vault   ", theme.muted_style()),
        Span::styled("g c ", theme.accent_style()),
        Span::styled("Code   ", theme.muted_style()),
        Span::styled("r ", theme.accent_style()),
        Span::styled("refresh", theme.muted_style()),
    ]));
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
        lines.push(Line::from(Span::styled(
            "No ring activity yet.".to_owned(),
            theme.muted_style(),
        )));
        lines.push(Line::from(
            "Run /ring <prompt> from the composer (:) or press Ctrl+K.".to_owned(),
        ));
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
        ViewId::Cockpit => cockpit_lines(state, max_cols),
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
    let show_composer = state.focus == FocusPane::Composer || !state.composer.is_empty();
    let (content_area, composer_area) = if show_composer && area.height >= 2 {
        let rows = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas::<2>(area);
        (rows[0], Some(rows[1]))
    } else {
        (area, None)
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

    if let Some(composer_rect) = composer_area {
        let text = format!(":{}_", clean(&state.composer));
        frame.render_widget(
            Paragraph::new(text)
                .style(theme.accent_style())
                .wrap(Wrap { trim: false }),
            composer_rect,
        );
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

fn modal_block<'a>(title: &'a str, state: &ShellState) -> Block<'a> {
    Block::bordered()
        .title(title.to_owned())
        .title_style(state.theme.accent_style())
        .border_style(state.theme.rule_style())
        .style(state.theme.surface_style())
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
    let modal = modal_area(area, 72, 24);
    frame.render_widget(Clear, modal);
    let help_lines: Vec<Line<'static>> = [
        "Ctrl+K            Command Palette",
        "F2 or \\            Toggle Inspector",
        "F3                Toggle Nav Rail",
        "F4                Dive HUD (loopback only)",
        "Alt+1..0          Jump to view",
        "g <letter>        Jump to view (SSH-safe)",
        "Tab / Shift+Tab   Cycle pane focus",
        "j / k             Move in list",
        "/                 Filter Ring feed",
        "r                 Refresh status",
        ":                 Focus composer",
        "?                 This help sheet",
        "Ctrl+Y / Ctrl+N   Allow / deny focused card",
        "/send             Approve focused strict email",
        "Ctrl+X            Cancel active Ring run",
        "Esc Esc           Dive emergency stop (Dive active)",
        "Ctrl+C / Ctrl+Q   Quit",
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
