//! Pure, testable Ops views for the Matte Workstation shell:
//! Models, Monitor, Activity, and Settings.
//!
//! Uses a single horizontal rule (no nested bordered boxes), sanitizes every
//! untrusted string with `sanitize_terminal_text`, degrades cleanly under
//! ASCII and `ColorMode::NoColor`, avoids ellipsis glyphs for running states (uses
//! `glyphs.running_frame(tick)`), and clips every output line to `max_cols`
//! via `unicode_width`.

use super::super::theme::{GlyphSet, Theme};
use crate::cli_output::sanitize_terminal_text;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const SETTINGS_ROW_COUNT: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelRow {
    pub id: String,
    pub role: String,
    pub loaded: bool,
    pub size_label: String,
    pub ctx_label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetEventRow {
    pub ts: String,
    pub dest: String,
    pub decision: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditEventRow {
    pub seq: u64,
    pub ts: String,
    pub kind: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpsViewData {
    pub models: Vec<ModelRow>,
    pub vram_used_mb: u64,
    pub vram_total_mb: u64,
    pub models_selected: usize,
    pub net_mode: String,
    pub net_blocked: u64,
    pub net_allowed: u64,
    pub net_events: Vec<NetEventRow>,
    pub audit_ok: Option<bool>,
    pub audit_head: Option<String>,
    pub audit_events: Vec<AuditEventRow>,
    pub audit_selected: usize,
    pub theme_label: String,
    pub reduced_motion: bool,
    pub ascii_mode: bool,
    pub bell_on_approval: bool,
    pub dry_run_default: bool,
    pub prefs_path: Option<String>,
    pub settings_selected: usize,
    pub loading: bool,
    pub error: Option<String>,
}

impl OpsViewData {
    pub fn move_models(&mut self, delta: isize) {
        self.models_selected = clamp_delta(self.models_selected, self.models.len(), delta);
    }

    pub fn move_audit(&mut self, delta: isize) {
        self.audit_selected = clamp_delta(self.audit_selected, self.audit_events.len(), delta);
    }

    pub fn move_settings(&mut self, delta: isize) {
        self.settings_selected = clamp_delta(self.settings_selected, SETTINGS_ROW_COUNT, delta);
    }
}

fn clamp_delta(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let cur = current.min(len - 1);
    if delta >= 0 {
        cur.saturating_add(delta as usize).min(len - 1)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    }
}

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw)
}

fn normalized_filter(filter: &str) -> String {
    clean(filter).trim().to_ascii_lowercase()
}

fn clip_spans_to_cols(line: Line<'static>, max_cols: usize) -> Line<'static> {
    if max_cols == 0 {
        return Line::from("");
    }
    let mut used = 0usize;
    let mut clipped: Vec<Span<'static>> = Vec::new();
    for span in line.spans {
        if used >= max_cols {
            break;
        }
        let mut buf = String::new();
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used.saturating_add(w) > max_cols {
                used = max_cols;
                break;
            }
            buf.push(ch);
            used += w;
        }
        if !buf.is_empty() {
            clipped.push(Span::styled(buf, span.style));
        }
    }
    Line::from(clipped)
}

fn finalize_lines(lines: Vec<Line<'static>>, max_rows: usize, max_cols: usize) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .take(max_rows)
        .map(|l| clip_spans_to_cols(l, max_cols))
        .collect()
}

fn rule_line(theme: &Theme, glyphs: &GlyphSet, max_cols: usize) -> Line<'static> {
    let unit_w = UnicodeWidthStr::width(glyphs.h_rule).max(1);
    let count = (max_cols.min(72)) / unit_w;
    Line::from(Span::styled(
        glyphs.h_rule.repeat(count.max(1)),
        theme.rule_style(),
    ))
}

fn append_status_banners(
    lines: &mut Vec<Line<'static>>,
    data: &OpsViewData,
    theme: &Theme,
    glyphs: &GlyphSet,
    needle: &str,
    tick: usize,
) {
    if let Some(ref err) = data.error {
        let safe_err = clean(err);
        if !safe_err.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("{} error: {safe_err}", glyphs.failed),
                theme.danger_style(),
            )));
        }
    }
    if data.loading {
        lines.push(Line::from(Span::styled(
            format!("{} loading", glyphs.running_frame(tick)),
            theme.accent_style(),
        )));
    }
    if !needle.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("filter: ".to_owned(), theme.secondary_style()),
            Span::raw(needle.to_owned()),
        ]));
    }
}

fn viewport_range(total: usize, selected: usize, max_items: usize) -> (usize, usize) {
    if total == 0 || max_items == 0 {
        return (0, 0);
    }
    if total <= max_items {
        return (0, total);
    }
    let sel = selected.min(total - 1);
    let half = max_items / 2;
    let start = sel.saturating_sub(half).min(total - max_items);
    (start, start + max_items)
}

fn vram_summary(used_mb: u64, total_mb: u64) -> String {
    if total_mb > 0 {
        format!(
            "VRAM {:.1}/{:.1} GB",
            used_mb as f64 / 1024.0,
            total_mb as f64 / 1024.0
        )
    } else if used_mb > 0 {
        format!("VRAM {:.1} GB used", used_mb as f64 / 1024.0)
    } else {
        "VRAM -".to_owned()
    }
}

fn net_mode_style(theme: &Theme, mode: &str) -> Style {
    let lc = mode.to_ascii_lowercase();
    if lc.contains("violation") {
        theme.danger_style()
    } else if lc.contains("lan") {
        theme.warning_style()
    } else if lc.contains("air-gap") || lc.contains("clean") {
        theme.success_style()
    } else {
        theme.secondary_style()
    }
}

fn net_decision_glyph_style(
    theme: &Theme,
    glyphs: &GlyphSet,
    decision: &str,
) -> (&'static str, Style) {
    let lc = decision.to_ascii_lowercase();
    if lc.contains("block") || lc.contains("deny") || lc.contains("violation") {
        (glyphs.denied, theme.danger_style())
    } else if lc.contains("lan") {
        (glyphs.done, theme.warning_style())
    } else if lc.contains("allow") {
        (glyphs.done, theme.success_style())
    } else {
        (glyphs.pending, theme.secondary_style())
    }
}

fn vram_gauge_spans(
    theme: &Theme,
    glyphs: &GlyphSet,
    used_mb: u64,
    total_mb: u64,
) -> Option<Line<'static>> {
    if total_mb == 0 {
        return None;
    }
    let width = 18usize;
    let ratio = (used_mb as f64 / total_mb as f64).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    let pct = ((used_mb.saturating_mul(100)) / total_mb).min(100);
    let (fill_ch, empty_ch) = if glyphs.unicode {
        ("█", "░")
    } else {
        ("#", ".")
    };
    let bar_style = if pct >= 92 {
        theme.danger_style()
    } else if pct >= 80 {
        theme.warning_style()
    } else {
        theme.accent_style()
    };
    Some(Line::from(vec![
        Span::styled(fill_ch.repeat(filled), bar_style),
        Span::styled(
            empty_ch.repeat(width.saturating_sub(filled)),
            theme.muted_style(),
        ),
        Span::styled(format!("  {pct}%"), theme.secondary_style()),
    ]))
}

pub fn render_models_lines(
    data: &OpsViewData,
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
    let needle = normalized_filter(filter);
    let mut header_spans = vec![
        Span::styled("Models".to_owned(), theme.accent_style()),
        Span::raw("  "),
        Span::styled(
            vram_summary(data.vram_used_mb, data.vram_total_mb),
            theme.secondary_style(),
        ),
    ];
    if data.loading {
        header_spans.push(Span::raw("  "));
        header_spans.push(Span::styled(
            glyphs.running_frame(tick).to_owned(),
            theme.accent_style(),
        ));
    }

    let mut lines = vec![Line::from(header_spans), rule_line(theme, glyphs, max_cols)];
    if let Some(gauge) = vram_gauge_spans(theme, glyphs, data.vram_used_mb, data.vram_total_mb) {
        lines.push(gauge);
    }
    append_status_banners(&mut lines, data, theme, glyphs, &needle, tick);

    if data.models.is_empty() {
        if !data.loading {
            lines.push(Line::from(Span::styled(
                "No models configured.".to_owned(),
                theme.muted_style(),
            )));
        }
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matches: Vec<(usize, &ModelRow)> = data
        .models
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            if needle.is_empty() {
                return true;
            }
            let id = clean(&m.id).to_ascii_lowercase();
            let role = clean(&m.role).to_ascii_lowercase();
            let size = clean(&m.size_label).to_ascii_lowercase();
            let ctx = clean(&m.ctx_label).to_ascii_lowercase();
            id.contains(&needle)
                || role.contains(&needle)
                || size.contains(&needle)
                || ctx.contains(&needle)
        })
        .collect();

    if matches.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no models match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let body_rows = max_rows.saturating_sub(lines.len());
    let selected_pos = matches
        .iter()
        .position(|(orig_idx, _)| *orig_idx == data.models_selected)
        .unwrap_or(0);
    let (start, end) = viewport_range(matches.len(), selected_pos, body_rows);

    for (orig_idx, model) in &matches[start..end] {
        let is_selected = *orig_idx == data.models_selected;
        let marker = if is_selected { glyphs.active } else { " " };
        let status_glyph = if model.loaded {
            glyphs.done
        } else {
            glyphs.pending
        };
        let id = clean(&model.id);
        let role = clean(&model.role);
        let size = clean(&model.size_label);
        let ctx = clean(&model.ctx_label);
        let state_tag = if model.loaded { "loaded" } else { "idle" };
        let text = format!("{marker} {status_glyph} {id} [{role}] {size} {ctx} ({state_tag})");
        let style = if is_selected {
            theme.focus_style()
        } else if model.loaded {
            theme.success_style()
        } else {
            theme.secondary_style()
        };
        lines.push(Line::from(Span::styled(text, style)));
    }

    finalize_lines(lines, max_rows, max_cols)
}

pub fn render_monitor_lines(
    data: &OpsViewData,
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
    let needle = normalized_filter(filter);
    let mode_clean = {
        let m = clean(&data.net_mode);
        if m.trim().is_empty() {
            "unknown".to_owned()
        } else {
            m
        }
    };
    let mut header_spans = vec![
        Span::styled("Monitor".to_owned(), theme.accent_style()),
        Span::raw("  "),
        Span::styled(mode_clean.clone(), net_mode_style(theme, &mode_clean)),
        Span::raw("  "),
        Span::styled(
            format!("blocked={} allowed={}", data.net_blocked, data.net_allowed),
            theme.secondary_style(),
        ),
    ];
    if data.loading {
        header_spans.push(Span::raw("  "));
        header_spans.push(Span::styled(
            glyphs.running_frame(tick).to_owned(),
            theme.accent_style(),
        ));
    }

    let mut lines = vec![Line::from(header_spans), rule_line(theme, glyphs, max_cols)];
    append_status_banners(&mut lines, data, theme, glyphs, &needle, tick);

    if data.net_events.is_empty() {
        if !data.loading {
            lines.push(Line::from(Span::styled(
                "No network events recorded.".to_owned(),
                theme.muted_style(),
            )));
        }
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matches: Vec<&NetEventRow> = data
        .net_events
        .iter()
        .filter(|ev| {
            if needle.is_empty() {
                return true;
            }
            let ts = clean(&ev.ts).to_ascii_lowercase();
            let dest = clean(&ev.dest).to_ascii_lowercase();
            let decision = clean(&ev.decision).to_ascii_lowercase();
            let reason = clean(&ev.reason).to_ascii_lowercase();
            ts.contains(&needle)
                || dest.contains(&needle)
                || decision.contains(&needle)
                || reason.contains(&needle)
        })
        .collect();

    if matches.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no network events match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let body_rows = max_rows.saturating_sub(lines.len());
    for ev in matches.into_iter().take(body_rows) {
        let ts = clean(&ev.ts);
        let dest = clean(&ev.dest);
        let decision = clean(&ev.decision);
        let reason = clean(&ev.reason);
        let (glyph, style) = net_decision_glyph_style(theme, glyphs, &decision);
        let line_text = if reason.is_empty() {
            format!("{glyph} {ts} {decision} {dest}")
        } else {
            format!("{glyph} {ts} {decision} {dest} ({reason})")
        };
        lines.push(Line::from(Span::styled(line_text, style)));
    }

    finalize_lines(lines, max_rows, max_cols)
}

pub fn render_activity_lines(
    data: &OpsViewData,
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
    let needle = normalized_filter(filter);
    let (audit_label, audit_style) = match data.audit_ok {
        Some(true) => (format!("{} audit ok", glyphs.done), theme.success_style()),
        Some(false) => (
            format!("{} AUDIT TAMPERED", glyphs.failed),
            theme.danger_style(),
        ),
        None => (
            format!("{} audit unknown", glyphs.pending),
            theme.muted_style(),
        ),
    };
    let mut header_spans = vec![
        Span::styled("Activity".to_owned(), theme.accent_style()),
        Span::raw("  "),
        Span::styled(audit_label, audit_style),
    ];
    if data.loading {
        header_spans.push(Span::raw("  "));
        header_spans.push(Span::styled(
            glyphs.running_frame(tick).to_owned(),
            theme.accent_style(),
        ));
    }

    let mut lines = vec![Line::from(header_spans), rule_line(theme, glyphs, max_cols)];
    if let Some(ref head) = data.audit_head {
        let safe_head = clean(head);
        if !safe_head.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("head: ".to_owned(), theme.secondary_style()),
                Span::raw(safe_head),
            ]));
        }
    }
    append_status_banners(&mut lines, data, theme, glyphs, &needle, tick);

    if data.audit_events.is_empty() {
        if !data.loading {
            lines.push(Line::from(Span::styled(
                "No audit events recorded.".to_owned(),
                theme.muted_style(),
            )));
        }
        return finalize_lines(lines, max_rows, max_cols);
    }

    let matches: Vec<(usize, &AuditEventRow)> = data
        .audit_events
        .iter()
        .enumerate()
        .filter(|(_, ev)| {
            if needle.is_empty() {
                return true;
            }
            let seq = ev.seq.to_string();
            let ts = clean(&ev.ts).to_ascii_lowercase();
            let kind = clean(&ev.kind).to_ascii_lowercase();
            let summary = clean(&ev.summary).to_ascii_lowercase();
            seq.contains(&needle)
                || ts.contains(&needle)
                || kind.contains(&needle)
                || summary.contains(&needle)
        })
        .collect();

    if matches.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no audit events match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let body_rows = max_rows.saturating_sub(lines.len());
    let selected_pos = matches
        .iter()
        .position(|(orig_idx, _)| *orig_idx == data.audit_selected)
        .unwrap_or(0);
    let (start, end) = viewport_range(matches.len(), selected_pos, body_rows);

    for (orig_idx, ev) in &matches[start..end] {
        let is_selected = *orig_idx == data.audit_selected;
        let marker = if is_selected { glyphs.active } else { " " };
        let ts = clean(&ev.ts);
        let kind = clean(&ev.kind);
        let summary = clean(&ev.summary);
        let line_text = format!("{marker} #{} {ts} {kind} {summary}", ev.seq);
        let style = if is_selected {
            theme.focus_style()
        } else {
            theme.secondary_style()
        };
        lines.push(Line::from(Span::styled(line_text, style)));
    }

    finalize_lines(lines, max_rows, max_cols)
}

pub fn render_settings_lines(
    data: &OpsViewData,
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
    let needle = normalized_filter(filter);
    let mut header_spans = vec![Span::styled("Settings".to_owned(), theme.accent_style())];
    if data.loading {
        header_spans.push(Span::raw("  "));
        header_spans.push(Span::styled(
            glyphs.running_frame(tick).to_owned(),
            theme.accent_style(),
        ));
    }

    let mut lines = vec![Line::from(header_spans), rule_line(theme, glyphs, max_cols)];
    if let Some(ref path) = data.prefs_path {
        let safe_path = clean(path);
        if !safe_path.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("prefs: ".to_owned(), theme.secondary_style()),
                Span::raw(safe_path),
            ]));
        }
    }
    append_status_banners(&mut lines, data, theme, glyphs, &needle, tick);

    let theme_val = {
        let t = clean(&data.theme_label);
        if t.trim().is_empty() {
            "-".to_owned()
        } else {
            t
        }
    };
    let rows = [
        ("theme", theme_val, "(saved)"),
        ("reduced_motion", on_off(data.reduced_motion).to_owned(), "(session)"),
        ("ascii_mode", on_off(data.ascii_mode).to_owned(), "(session)"),
        (
            "bell_on_approval",
            on_off(data.bell_on_approval).to_owned(),
            "(session)",
        ),
        ("dry_run_default", on_off(data.dry_run_default).to_owned(), "(session)"),
    ];

    let matches: Vec<(usize, &(&str, String, &str))> = rows
        .iter()
        .enumerate()
        .filter(|(_, (k, v, scope))| {
            needle.is_empty()
                || k.to_ascii_lowercase().contains(&needle)
                || v.to_ascii_lowercase().contains(&needle)
                || scope.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    if matches.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no settings match filter)".to_owned(),
            theme.muted_style(),
        )));
        return finalize_lines(lines, max_rows, max_cols);
    }

    let body_rows = max_rows.saturating_sub(lines.len());
    let selected_pos = matches
        .iter()
        .position(|(orig_idx, _)| *orig_idx == data.settings_selected)
        .unwrap_or(0);
    let (start, end) = viewport_range(matches.len(), selected_pos, body_rows);

    for (orig_idx, (key, value, scope)) in &matches[start..end] {
        let is_selected = *orig_idx == data.settings_selected;
        let marker = if is_selected { glyphs.active } else { " " };
        let style = if is_selected {
            theme.focus_style()
        } else {
            theme.secondary_style()
        };
        let scope_style = if is_selected {
            theme.focus_style()
        } else {
            theme.muted_style()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker} {key:<18} {value:<14}"), style),
            Span::styled((*scope).to_owned(), scope_style),
        ]));
    }

    finalize_lines(lines, max_rows, max_cols)
}

const fn on_off(flag: bool) -> &'static str {
    if flag {
        "on"
    } else {
        "off"
    }
}
