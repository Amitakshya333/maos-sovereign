use crate::ring_cli::{format_email_preview, format_file_ops_preview, format_plan_line};
use crate::tui::state::{
    format_role_tag, is_ring_strict_approval, sanitize_multiline_text, sanitize_terminal_text,
    ApprovalCardState, InputOverlay, RingTabState, SystemLevel, TranscriptEntry, TuiState, TuiTab,
};
use sovereign_agent::ring::{FileOpsPreview, StepStatus, Tier};
use sovereign_safety::AuditVerifyStatus;
use sovereign_types::{ArtifactKind, NetStatus};
use std::collections::HashSet;
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCaps {
    pub width: u16,
    pub height: u16,
    pub color: bool,
    pub unicode: bool,
}

impl TerminalCaps {
    pub fn detect(width: u16, height: u16, color_supported: bool) -> Self {
        let no_color = std::env::var("NO_COLOR").is_ok();
        let lang = format!(
            "{}{}{}",
            std::env::var("LANG").unwrap_or_default(),
            std::env::var("LC_ALL").unwrap_or_default(),
            std::env::var("LC_CTYPE").unwrap_or_default()
        )
        .to_ascii_uppercase();
        let ascii_locale = lang.starts_with("C.")
            || lang == "C"
            || lang.starts_with("POSIX")
            || lang.contains("US-ASCII")
            || lang.contains("ANSI_X3.4");
        let no_unicode = matches!(
            std::env::var("NO_UNICODE")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "1" | "true" | "yes" | "on"
        ) || ascii_locale;
        Self {
            width: width.max(20),
            height: height.max(10),
            color: color_supported && !no_color,
            unicode: !no_unicode,
        }
    }
}

struct BoxChars {
    tl: &'static str,
    tr: &'static str,
    bl: &'static str,
    br: &'static str,
    h: &'static str,
    v: &'static str,
    dot: &'static str,
    diamond: &'static str,
    ellipsis: &'static str,
}

impl BoxChars {
    fn for_caps(unicode: bool) -> Self {
        if unicode {
            Self {
                tl: "╭",
                tr: "╮",
                bl: "╰",
                br: "╯",
                h: "─",
                v: "│",
                dot: "●",
                diamond: "◈",
                ellipsis: "…",
            }
        } else {
            Self {
                tl: "+",
                tr: "+",
                bl: "+",
                br: "+",
                h: "-",
                v: "|",
                dot: "*",
                diamond: "#",
                ellipsis: ".",
            }
        }
    }
}

const SOVEREIGN_LOGO: [&str; 5] = [
    "███╗   ███╗ █████╗  ██████╗ ███████╗",
    "████╗ ████║██╔══██╗██╔═══██╗██╔════╝",
    "██╔████╔██║███████║██║   ██║███████╗",
    "██║╚██╔╝██║██╔══██║██║   ██║╚════██║",
    "██║ ╚═╝ ██║██║  ██║╚██████╔╝███████║",
];

#[derive(Clone, Copy)]
struct Palette {
    color: bool,
}

impl Palette {
    fn paint(&self, ansi: &str, text: &str) -> String {
        if !self.color || text.is_empty() {
            text.to_owned()
        } else {
            format!("\x1b[{ansi}m{text}\x1b[0m")
        }
    }

    fn bold_white(&self, text: &str) -> String {
        self.paint("1;97", text)
    }
    fn white(&self, text: &str) -> String {
        self.paint("97", text)
    }
    fn silver(&self, text: &str) -> String {
        self.paint("37", text)
    }
    fn muted(&self, text: &str) -> String {
        self.paint("90", text)
    }
    fn border(&self, text: &str) -> String {
        self.paint("90", text)
    }
    fn cyan(&self, text: &str) -> String {
        self.paint("96", text)
    }
    fn green(&self, text: &str) -> String {
        self.paint("92", text)
    }
    fn amber(&self, text: &str) -> String {
        self.paint("93", text)
    }
    fn red(&self, text: &str) -> String {
        self.paint("91", text)
    }
    fn selected_row(&self, text: &str) -> String {
        if !self.color {
            text.to_owned()
        } else {
            format!("\x1b[1;30;107m{text}\x1b[0m")
        }
    }
    fn level(&self, lvl: SystemLevel, text: &str) -> String {
        match lvl {
            SystemLevel::Info => self.cyan(text),
            SystemLevel::Ok => self.green(text),
            SystemLevel::Warn => self.amber(text),
            SystemLevel::Error => self.red(text),
        }
    }
}

/// Visible display width of a terminal string ignoring ANSI CSI sequences.
pub fn visible_width(s: &str) -> usize {
    let plain = console::strip_ansi_codes(s);
    plain
        .chars()
        .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(0))
        .sum()
}

/// Fit an ANSI-styled line cleanly into exact `width` display columns (truncating if wider,
/// closing ANSI resets, and right-padding with spaces).
pub fn fit_line(s: &str, width: usize, ellipsis: &str) -> String {
    if width == 0 {
        return String::new();
    }
    let total_w = visible_width(s);
    let has_ansi = s.contains('\x1b');
    let clipped = total_w > width;
    let ell_w = visible_width(ellipsis);
    let limit = if clipped {
        width.saturating_sub(ell_w)
    } else {
        width
    };

    let mut out = String::with_capacity(s.len() + 16);
    let mut used = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if chars.peek() == Some(&'[') {
                if let Some(bracket) = chars.next() {
                    out.push(bracket);
                }
                for seq_ch in chars.by_ref() {
                    out.push(seq_ch);
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
            }
            continue;
        }
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }

    if clipped && used + ell_w <= width {
        out.push_str(ellipsis);
        used += ell_w;
    }
    if has_ansi {
        out.push_str("\x1b[0m");
    }
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

pub fn center_line(s: &str, width: usize, ellipsis: &str) -> String {
    let w = visible_width(s);
    if w >= width {
        return fit_line(s, width, ellipsis);
    }
    let left = (width - w) / 2;
    let right = width - w - left;
    let reset = if s.contains('\x1b') { "\x1b[0m" } else { "" };
    format!("{}{s}{reset}{}", " ".repeat(left), " ".repeat(right))
}

pub fn wrap_plain_text(s: &str, width: usize) -> Vec<String> {
    let w = width.max(1);
    let mut rows = Vec::new();
    for raw_line in s.split('\n') {
        if raw_line.is_empty() {
            rows.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut current_w = 0usize;
        for token in raw_line.split_inclusive(' ') {
            let tok_w = visible_width(token);
            if current_w + tok_w <= w {
                current.push_str(token);
                current_w += tok_w;
            } else if tok_w > w {
                for ch in token.chars() {
                    let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                    if current_w + cw > w && !current.is_empty() {
                        rows.push(current.trim_end().to_owned());
                        current.clear();
                        current_w = 0;
                    }
                    current.push(ch);
                    current_w += cw;
                }
            } else {
                if !current.is_empty() {
                    rows.push(current.trim_end().to_owned());
                }
                current = token.trim_start().to_owned();
                current_w = visible_width(&current);
            }
        }
        if !current.is_empty() {
            rows.push(current.trim_end().to_owned());
        }
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

fn format_bytes(bytes: Option<u64>) -> String {
    match bytes {
        None => "N/A".to_owned(),
        Some(b) if b >= 1024 * 1024 * 1024 => {
            format!("{:.2} GiB", b as f64 / (1024.0 * 1024.0 * 1024.0))
        }
        Some(b) => format!("{} MiB", b / (1024 * 1024)),
    }
}

fn format_kind(kind: &ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Xlsx => "xlsx",
        ArtifactKind::Docx => "docx",
        ArtifactKind::Pptx => "pptx",
        ArtifactKind::Png => "png",
        ArtifactKind::Text => "text",
    }
}

/// Render a complete full-screen frame clamped strictly to `caps.width x caps.height`.
pub fn render_frame(state: &mut TuiState, caps: TerminalCaps) -> String {
    let w = caps.width as usize;
    let h = caps.height as usize;
    let p = Palette { color: caps.color };
    let b = BoxChars::for_caps(caps.unicode);
    let mut lines: Vec<String> = Vec::with_capacity(h);

    // 1. Header
    let mode_tag = if state.embedded_daemon {
        "EMBEDDED"
    } else {
        "ATTACHED"
    };
    let left_title = format!(
        "{} {} {} {}",
        p.cyan(b.diamond),
        p.bold_white("MAOS SOVEREIGN"),
        p.muted("//"),
        p.silver(&format!("MISSION CONTROL [{mode_tag}]"))
    );
    let telemetry = build_header_telemetry(state, &p, b.v);
    let gap = w
        .saturating_sub(visible_width(&left_title))
        .saturating_sub(visible_width(&telemetry));
    if visible_width(&left_title) + 2 + visible_width(&telemetry) <= w {
        lines.push(format!("{left_title}{}{telemetry}", " ".repeat(gap)));
    } else {
        lines.push(fit_line(&left_title, w, b.ellipsis));
        lines.push(fit_line(&telemetry, w, b.ellipsis));
    }
    lines.push(p.border(&b.h.repeat(w)));

    // 2. Narrow top tab strip if terminal width < 100
    let rail_w = if w >= 100 { 26 } else { 0 };
    if rail_w == 0 {
        let strip = render_compact_tab_strip(state, &p);
        lines.push(fit_line(&strip, w, b.ellipsis));
        lines.push(p.border(&b.h.repeat(w)));
    }

    // 3. Reserve bottom rows (overlay + pending alert + status + hotkeys)
    let has_overlay = state.overlay != InputOverlay::None;
    let show_global_approval_bar =
        !state.pending_approvals.is_empty() && state.active_tab != TuiTab::Approvals;
    let footer_rows = 3 + usize::from(has_overlay) + usize::from(show_global_approval_bar);
    let body_rows = h.saturating_sub(lines.len() + footer_rows).max(4);
    let main_w = if rail_w > 0 {
        w.saturating_sub(rail_w + 3).max(20)
    } else {
        w
    };

    // 4. Render main pane
    let mut main_lines = Vec::new();
    match state.active_tab {
        TuiTab::Chat => render_chat_tab(state, &mut main_lines, main_w, body_rows, &p, &b),
        TuiTab::Knowledge => {
            render_knowledge_tab(state, &mut main_lines, main_w, body_rows, &p, &b)
        }
        TuiTab::Approvals => {
            render_approvals_tab(state, &mut main_lines, main_w, body_rows, &p, &b)
        }
        TuiTab::Artifacts => {
            render_artifacts_tab(state, &mut main_lines, main_w, body_rows, &p, &b)
        }
        TuiTab::Models => render_models_tab(state, &mut main_lines, main_w, body_rows, &p, &b),
        TuiTab::Monitor => render_monitor_tab(state, &mut main_lines, main_w, body_rows, &p, &b),
        TuiTab::Audit => render_audit_tab(state, &mut main_lines, main_w, body_rows, &p, &b),
        TuiTab::Ring => render_ring_tab(state, &mut main_lines, main_w, body_rows, &p, &b),
    }

    if rail_w > 0 {
        let rail_lines = render_right_rail(state, rail_w, body_rows, &p, &b);
        for row in 0..body_rows {
            let left = main_lines.get(row).map(String::as_str).unwrap_or("");
            let right = rail_lines.get(row).map(String::as_str).unwrap_or("");
            lines.push(format!(
                "{} {} {}",
                fit_line(left, main_w, b.ellipsis),
                p.border(b.v),
                fit_line(right, rail_w, b.ellipsis)
            ));
        }
    } else {
        for row in 0..body_rows {
            let line = main_lines.get(row).map(String::as_str).unwrap_or("");
            lines.push(fit_line(line, w, b.ellipsis));
        }
    }

    // 5. Optional overlay bar / global approval alert / status / hotkey bar
    if has_overlay {
        let overlay_text = render_overlay_line(state, &p, w, b.ellipsis);
        lines.push(fit_line(&overlay_text, w, b.ellipsis));
    }
    if show_global_approval_bar {
        let top = &state.pending_approvals[0];
        let hint = if is_ring_strict_approval(top) {
            "type /send in [8] Ring  Ctrl+N Deny  or [3] Approvals"
        } else {
            "Ctrl+Y Allow  Ctrl+N Deny  or [3] Approvals"
        };
        let alert = format!(
            "{} APPROVAL PENDING: {} ({}) {} {hint}",
            p.amber("[!]"),
            p.bold_white(&sanitize_terminal_text(&top.tool)),
            p.muted(&sanitize_terminal_text(&top.id)),
            p.border(b.v)
        );
        lines.push(fit_line(&alert, w, b.ellipsis));
    }

    lines.push(p.border(&b.h.repeat(w)));
    let status_tag = p.level(state.status_level, "STATUS");
    let bot_tag = format!(
        "BOT: {} | PENDING: {}",
        state.selected_bot_id,
        state.pending_approvals.len()
    );
    let status_line = format!(
        "{status_tag}  {}  {}  {}",
        p.white(&state.status_message),
        p.border(b.v),
        p.muted(&bot_tag)
    );
    lines.push(fit_line(&status_line, w, b.ellipsis));

    let hotkeys = render_hotkey_footer(state, &p);
    lines.push(fit_line(&hotkeys, w, b.ellipsis));

    while lines.len() < h {
        lines.push(" ".repeat(w));
    }
    lines.truncate(h);
    lines.join("\n")
}

fn build_header_telemetry(state: &TuiState, p: &Palette, sep: &str) -> String {
    let api_seg = match state.api_online {
        Some(true) if state.auth_required => p.amber("API: AUTH"),
        Some(true) => p.green("API: ONLINE"),
        Some(false) => p.red("API: OFFLINE"),
        None => p.muted("API: CHECKING"),
    };
    let model_seg = match state
        .status
        .as_ref()
        .and_then(|s| s.model_resident.as_deref())
    {
        Some(m) => p.cyan(&format!("MODEL: {}", sanitize_terminal_text(m))),
        None => p.muted("MODEL: IDLE"),
    };
    let vram_seg = match state
        .status
        .as_ref()
        .and_then(|s| s.vram_used_mb.zip(s.vram_total_mb))
    {
        Some((u, t)) => p.silver(&format!("VRAM: {u}/{t} MiB")),
        None => p.muted("VRAM: N/A"),
    };
    let net_seg = match state.status.as_ref().map(|s| &s.net_status) {
        Some(NetStatus::Clean) => p.green("NET: CLEAN"),
        Some(NetStatus::LanScoped(v)) => p.amber(&format!("NET: LAN({})", v.len())),
        Some(NetStatus::Violation(v)) => p.red(&format!("NET: VIOL({})", v.len())),
        Some(NetStatus::MonitorError(_)) => p.red("NET: MON_ERR"),
        None => p.muted("NET: --"),
    };
    let audit_seg = match state.status.as_ref().map(|s| s.audit_ok) {
        Some(true) => p.green("AUDIT: OK"),
        Some(false) => p.red("AUDIT: ERR"),
        None => p.muted("AUDIT: --"),
    };
    format!(
        "{api_seg} {} {model_seg} {} {vram_seg} {} {net_seg} {} {audit_seg}",
        p.border(sep),
        p.border(sep),
        p.border(sep),
        p.border(sep)
    )
}

fn render_compact_tab_strip(state: &TuiState, p: &Palette) -> String {
    state
        .visible_tabs()
        .into_iter()
        .map(|tab| {
            let label = match tab {
                TuiTab::Approvals if !state.pending_approvals.is_empty() => {
                    format!(
                        "{}:{}({})",
                        tab.number(),
                        tab.label(),
                        state.pending_approvals.len()
                    )
                }
                TuiTab::Ring if state.ring.running => {
                    format!("{}:{}*", tab.number(), tab.label())
                }
                _ => format!("{}:{}", tab.number(), tab.label()),
            };
            if tab == state.active_tab {
                p.selected_row(&format!(" [{label}] "))
            } else {
                p.muted(&format!(" [{label}]"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_right_rail(
    state: &TuiState,
    rail_w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) -> Vec<String> {
    let mut rows = vec![String::new(); body_rows];
    if body_rows == 0 {
        return rows;
    }
    rows[0] = p.muted("MISSION EXPLORER");

    for (idx, tab) in state.visible_tabs().into_iter().enumerate() {
        let row_idx = 2 + idx;
        if row_idx >= body_rows {
            break;
        }
        let left = format!(" [{}] {}", tab.number(), tab.label());
        let right = match tab {
            TuiTab::Chat => state.selected_bot_id.clone(),
            TuiTab::Knowledge => state
                .kb_status
                .as_ref()
                .map(|k| format!("{}", k.doc_count))
                .unwrap_or_else(|| "-".to_owned()),
            TuiTab::Approvals => format!("{}", state.pending_approvals.len()),
            TuiTab::Artifacts => format!("{}", state.artifacts.len()),
            TuiTab::Models => state
                .models
                .as_ref()
                .map(|m| format!("{}", m.models.len()))
                .unwrap_or_else(|| "-".to_owned()),
            TuiTab::Monitor => match state.netmon.as_ref().map(|n| &n.net_status) {
                Some(NetStatus::Clean) => "CLEAN".to_owned(),
                Some(NetStatus::LanScoped(v)) => format!("LAN({})", v.len()),
                Some(NetStatus::Violation(_)) => "VIOL".to_owned(),
                Some(NetStatus::MonitorError(_)) => "ERR".to_owned(),
                None => "-".to_owned(),
            },
            TuiTab::Audit => format!("{}", state.audit_events.len()),
            TuiTab::Ring => {
                if state.ring.running {
                    "RUN".to_owned()
                } else if state.ring.pending_approval.is_some() {
                    "!".to_owned()
                } else {
                    format!("{}", state.ring.undo_journals.len())
                }
            }
        };
        let gap = rail_w
            .saturating_sub(visible_width(&left))
            .saturating_sub(visible_width(&right))
            .saturating_sub(1);
        let combined = format!("{left}{} {right}", " ".repeat(gap));
        rows[row_idx] = if tab == state.active_tab {
            p.selected_row(&fit_line(&combined, rail_w, b.ellipsis))
        } else if (tab == TuiTab::Approvals && !state.pending_approvals.is_empty())
            || (tab == TuiTab::Ring && state.ring.pending_approval.is_some())
        {
            format!(
                "{}{}{}",
                p.amber(&left),
                " ".repeat(gap + 1),
                p.amber(&right)
            )
        } else {
            format!(
                "{}{}{}",
                p.silver(&left),
                " ".repeat(gap + 1),
                p.muted(&right)
            )
        };
    }

    let snap_start = 11;
    if snap_start + 1 < body_rows {
        rows[snap_start] = p.border(&b.h.repeat(rail_w));
        rows[snap_start + 1] = p.muted("DAEMON SNAPSHOT");
        let snap_items = [
            (
                "KB Mode",
                state
                    .kb_status
                    .as_ref()
                    .map(|k| k.kb_mode.as_str())
                    .or_else(|| state.status.as_ref().and_then(|s| s.kb_mode.as_deref()))
                    .unwrap_or("--")
                    .to_owned(),
            ),
            (
                "Sandbox",
                state
                    .status
                    .as_ref()
                    .and_then(|s| s.sandbox_tier.as_deref())
                    .unwrap_or("--")
                    .to_owned(),
            ),
            (
                "Review",
                state
                    .kb_status
                    .as_ref()
                    .map(|k| k.requires_review_count.to_string())
                    .unwrap_or_else(|| "--".to_owned()),
            ),
            (
                "Queue",
                state
                    .status
                    .as_ref()
                    .map(|s| s.gpu_queue_depth.to_string())
                    .unwrap_or_else(|| "--".to_owned()),
            ),
            (
                "URL",
                state.base_url.trim_start_matches("http://").to_owned(),
            ),
        ];
        for (i, (k, v)) in snap_items.into_iter().enumerate() {
            let r = snap_start + 2 + i;
            if r >= body_rows {
                break;
            }
            let gap = rail_w
                .saturating_sub(visible_width(k))
                .saturating_sub(visible_width(&v))
                .saturating_sub(2);
            rows[r] = format!(
                " {}{}{}",
                p.muted(k),
                " ".repeat(gap.max(1)),
                p.white(&sanitize_terminal_text(&v))
            );
        }
    }

    rows
}

fn render_chat_tab(
    state: &mut TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    let prompt_rows = if state.attachments.is_empty() { 4 } else { 5 };
    let viewport_rows = body_rows.saturating_sub(prompt_rows).max(1);
    state.chat_last_viewport_rows = viewport_rows;

    if state.transcript.is_empty() {
        state.chat_last_total_rows = 0;
        let mut home = Vec::new();
        home.push(String::new());
        if w >= 42 {
            for row in SOVEREIGN_LOGO {
                home.push(center_line(&p.silver(row), w, b.ellipsis));
            }
        } else {
            home.push(center_line(&p.bold_white("MAOS SOVEREIGN"), w, b.ellipsis));
        }
        home.push(center_line(
            &p.muted("Air-Gapped Industrial AI Mission Control"),
            w,
            b.ellipsis,
        ));
        home.push(String::new());

        // Persona selector pill row
        let bot_pills: Vec<String> = state
            .available_bot_ids()
            .into_iter()
            .map(|id| {
                if id == state.selected_bot_id {
                    p.selected_row(&format!(" {id} "))
                } else {
                    p.muted(&format!("[{id}]"))
                }
            })
            .collect();
        home.push(center_line(&bot_pills.join(" "), w, b.ellipsis));
        if let Some(bot) = state.active_bot() {
            home.push(center_line(
                &p.muted(&format!(
                    "{} ({}) · tools: {}",
                    sanitize_terminal_text(&bot.name),
                    format_role_tag(bot.model_role),
                    bot.tools.join(", ")
                )),
                w,
                b.ellipsis,
            ));
        }
        home.push(String::new());

        // Systems truth card
        let card_w = w.clamp(12, 78);
        let inner_w = card_w.saturating_sub(4);
        let pad_left = " ".repeat(w.saturating_sub(card_w) / 2);
        home.push(format!(
            "{pad_left}{}",
            p.border(&format!("{}{}{}", b.tl, b.h.repeat(card_w - 2), b.tr))
        ));
        let truth_rows = [
            (
                "Daemon",
                match state.api_online {
                    Some(true) if state.auth_required => p.amber("ONLINE (TOKEN REQUIRED)"),
                    Some(true) => p.green(&format!("ONLINE ({})", state.base_url)),
                    Some(false) => p.red(&format!(
                        "OFFLINE ({})",
                        state.health_error.as_deref().unwrap_or("unreachable")
                    )),
                    None => p.muted("CONNECTING..."),
                },
            ),
            (
                "Air-Gap",
                match state.netmon.as_ref().map(|n| &n.net_status) {
                    Some(NetStatus::Clean) => p.green("CLEAN (0 external sockets)"),
                    Some(NetStatus::LanScoped(v)) => {
                        p.amber(&format!("LAN ({} approved socket(s))", v.len()))
                    }
                    Some(NetStatus::Violation(v)) => {
                        p.red(&format!("VIOLATION ({} external socket(s))", v.len()))
                    }
                    Some(NetStatus::MonitorError(e)) => {
                        p.red(&format!("MONITOR ERROR ({})", sanitize_terminal_text(e)))
                    }
                    None => p.muted(
                        state
                            .netmon_error
                            .as_deref()
                            .unwrap_or("Awaiting monitor snapshot"),
                    ),
                },
            ),
            (
                "Knowledge",
                match &state.kb_status {
                    Some(k) => p.white(&format!(
                        "{} · {} docs · {} chunks · {} needs review",
                        k.kb_mode, k.doc_count, k.chunk_count, k.requires_review_count
                    )),
                    None => p.muted(state.kb_status_error.as_deref().unwrap_or("Unavailable")),
                },
            ),
            (
                "GPU / LLM",
                match &state.models {
                    Some(m) => {
                        let resident = m
                            .model_resident
                            .as_deref()
                            .map(sanitize_terminal_text)
                            .unwrap_or_else(|| "idle (on-demand)".to_owned());
                        let vram = match (m.vram_used_mb, m.vram_total_mb) {
                            (Some(u), Some(t)) => format!(" · {u}/{t} MiB"),
                            _ => String::new(),
                        };
                        p.cyan(&format!("{resident}{vram} ({} configured)", m.models.len()))
                    }
                    None => p.muted(
                        state
                            .models_error
                            .as_deref()
                            .unwrap_or("No models snapshot"),
                    ),
                },
            ),
        ];
        for (label, val) in truth_rows {
            let row_body = format!("{}  {}", p.muted(&format!("{label:<10}")), val);
            home.push(format!(
                "{pad_left}{} {} {}",
                p.border(b.v),
                fit_line(&row_body, inner_w, b.ellipsis),
                p.border(b.v)
            ));
        }
        home.push(format!(
            "{pad_left}{}",
            p.border(&format!("{}{}{}", b.bl, b.h.repeat(card_w - 2), b.br))
        ));
        home.push(String::new());
        home.push(center_line(
            &p.muted("Try: \"Summarize P-12 vibration log\" · /search P-12 · /verify · /help"),
            w,
            b.ellipsis,
        ));

        let top_pad = viewport_rows.saturating_sub(home.len()) / 2;
        for _ in 0..top_pad {
            out.push(String::new());
        }
        for line in home.into_iter().take(viewport_rows) {
            out.push(line);
        }
        while out.len() < viewport_rows {
            out.push(String::new());
        }
    } else {
        let content_w = w.saturating_sub(2).max(12);
        let mut rendered_rows = Vec::new();
        for entry in &state.transcript {
            render_transcript_entry(entry, content_w, &mut rendered_rows, p, b);
            rendered_rows.push(String::new());
        }
        state.chat_last_total_rows = rendered_rows.len();
        let max_scroll = rendered_rows.len().saturating_sub(viewport_rows);
        if state.chat_scroll_from_bottom > max_scroll {
            state.chat_scroll_from_bottom = max_scroll;
        }
        let end = rendered_rows
            .len()
            .saturating_sub(state.chat_scroll_from_bottom);
        let start = end.saturating_sub(viewport_rows);
        let slice = &rendered_rows[start..end];
        for _ in 0..viewport_rows.saturating_sub(slice.len()) {
            out.push(String::new());
        }
        out.extend_from_slice(slice);
        if state.chat_scroll_from_bottom > 0 && !out.is_empty() {
            let last_idx = out.len() - 1;
            out[last_idx] = p.amber(&format!(
                "  [scrolled +{} lines — PgDn / End for live bottom]",
                state.chat_scroll_from_bottom
            ));
        }
    }

    // Bottom prompt box
    if !state.attachments.is_empty() {
        out.push(p.cyan(&format!(
            "  Attachments ({}): {}",
            state.attachments.len(),
            state.attachments.join(", ")
        )));
    }
    let placeholder = if state.chat_streaming {
        p.amber("Streaming... (Esc or /cancel to abort, Ctrl+Y/N for approvals)")
    } else {
        p.muted("Ask a question, request xlsx/docx/pptx, or type /help...")
    };
    render_prompt_box(
        out,
        w,
        p,
        b,
        &state.selected_bot_id,
        &state.prompt_input,
        &placeholder,
    );
}

/// Shared bottom prompt-box renderer reused by Chat and Ring tabs.
fn render_prompt_box(
    out: &mut Vec<String>,
    w: usize,
    p: &Palette,
    b: &BoxChars,
    badge: &str,
    input: &str,
    placeholder_styled: &str,
) {
    out.push(p.border(&b.h.repeat(w)));
    let box_w = w.max(12);
    let inner_w = box_w.saturating_sub(4);
    let prefix = format!("{} {} ", p.cyan(&format!("[{badge}]")), p.bold_white(">"));
    let prefix_w = visible_width(&prefix);
    let avail_input = inner_w.saturating_sub(prefix_w + 2);
    let input_view = if input.is_empty() {
        placeholder_styled.to_owned()
    } else {
        let tail = tail_fit(input, avail_input);
        format!("{}{}", p.white(&tail), p.bold_white("_"))
    };
    let prompt_row = format!(
        "{} {} {}",
        p.cyan(b.v),
        fit_line(&format!("{prefix}{input_view}"), inner_w, b.ellipsis),
        p.cyan(b.v)
    );
    out.push(p.cyan(&format!("{}{}{}", b.tl, b.h.repeat(box_w - 2), b.tr)));
    out.push(prompt_row);
    out.push(p.cyan(&format!("{}{}{}", b.bl, b.h.repeat(box_w - 2), b.br)));
}

/// Render the Ring tab (left 60% plan checklist + feed, right 40% approval/result/undo, bottom prompt).
fn render_ring_tab(
    state: &mut TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    let viewport_rows = body_rows.saturating_sub(4).max(1);
    let two_col = w >= 64;
    let left_w = if two_col { ((w * 3) / 5).max(30) } else { w };
    let right_w = if two_col {
        w.saturating_sub(left_w + 3).max(16)
    } else {
        0
    };

    let mut left_rows = render_ring_left_pane(&mut state.ring, left_w, viewport_rows, p, b);
    left_rows.resize(viewport_rows, String::new());

    if two_col {
        let mut right_rows = render_ring_right_pane(&state.ring, right_w, viewport_rows, p, b);
        right_rows.resize(viewport_rows, String::new());
        for row in 0..viewport_rows {
            out.push(format!(
                "{} {} {}",
                fit_line(&left_rows[row], left_w, b.ellipsis),
                p.border(b.v),
                fit_line(&right_rows[row], right_w, b.ellipsis)
            ));
        }
    } else {
        for left_line in left_rows.iter().take(viewport_rows) {
            out.push(fit_line(left_line, w, b.ellipsis));
        }
    }

    let badge = if state.ring.dry_run {
        "ring:DRY"
    } else {
        "ring"
    };
    let placeholder = if !state.ring.enabled {
        p.muted("Ring mode disabled ([ring] enabled = false in daemon config)...")
    } else if state.ring.running {
        p.amber("Ring run active... (Ctrl+X cancel, Ctrl+Y/N or /send for approval)")
    } else {
        p.muted("Give Ring a multi-step goal, u undo newest, or /dry /undo /resume...")
    };
    render_prompt_box(out, w, p, b, badge, &state.prompt_input, &placeholder);
}

fn render_ring_left_pane(
    ring: &mut RingTabState,
    w: usize,
    viewport_rows: usize,
    p: &Palette,
    b: &BoxChars,
) -> Vec<String> {
    let mut fixed = Vec::new();
    let mode_tag = if ring.dry_run {
        p.amber("DRY-RUN")
    } else if ring.running {
        p.amber("RUNNING")
    } else if !ring.enabled {
        p.muted("DISABLED")
    } else if ring.done_status.is_some() {
        p.green("DONE")
    } else {
        p.muted("IDLE")
    };
    let route_label = ring
        .route_line
        .as_deref()
        .map(sanitize_terminal_text)
        .unwrap_or_else(|| "ready".to_owned());
    fixed.push(fit_line(
        &format!(
            " {} [{}]  {}",
            p.bold_white("RING"),
            mode_tag,
            p.muted(&route_label)
        ),
        w,
        b.ellipsis,
    ));
    fixed.push(p.border(&b.h.repeat(w)));

    if !ring.enabled {
        fixed.push(fit_line(
            &p.muted(" Ring is disabled in daemon config ([ring] enabled = false)."),
            w,
            b.ellipsis,
        ));
        return fixed;
    }

    if let Some(plan) = &ring.plan {
        let max_plan_rows = (viewport_rows / 2).max(3);
        fixed.push(p.silver(&format!(" Plan ({} steps):", plan.steps.len())));
        for (idx, step) in plan.steps.iter().enumerate() {
            if fixed.len() + 1 >= max_plan_rows && idx + 1 < plan.steps.len() {
                fixed.push(p.muted(&format!("  … {} more steps", plan.steps.len() - idx)));
                break;
            }
            let line = format_plan_line(idx + 1, step);
            let styled = match step.status {
                StepStatus::Done => p.green(&line),
                StepStatus::Failed | StepStatus::Denied => p.red(&line),
                StepStatus::Running | StepStatus::WaitingApproval => p.amber(&line),
                StepStatus::Skipped | StepStatus::SkippedDryRun => p.muted(&line),
                StepStatus::Pending => p.silver(&line),
            };
            fixed.push(fit_line(&format!(" {styled}"), w, b.ellipsis));
        }
        fixed.push(p.border(&b.h.repeat(w)));
    }

    let feed_viewport = viewport_rows.saturating_sub(fixed.len());
    if feed_viewport == 0 {
        return fixed;
    }

    let content_w = w.saturating_sub(2).max(12);
    let mut feed_rows = Vec::new();
    for item in &ring.feed {
        for line in wrap_plain_text(&sanitize_multiline_text(&item.text), content_w) {
            feed_rows.push(format!(" {}", p.level(item.level, &line)));
        }
    }
    if !ring.prose_buf.is_empty() {
        for raw_line in sanitize_multiline_text(&ring.prose_buf).lines() {
            for wrapped in wrap_plain_text(raw_line, content_w) {
                feed_rows.push(format!(" {}", p.white(&wrapped)));
            }
        }
    }
    if feed_rows.is_empty() && ring.plan.is_none() {
        feed_rows.push(format!(
            " {}",
            p.muted("Type a goal (e.g. \"Organize downloads\") or /ring <prompt>.")
        ));
    }

    ring.last_viewport_rows = feed_viewport;
    ring.last_total_rows = feed_rows.len();
    let max_scroll = feed_rows.len().saturating_sub(feed_viewport);
    if ring.scroll_from_bottom > max_scroll {
        ring.scroll_from_bottom = max_scroll;
    }
    let end = feed_rows.len().saturating_sub(ring.scroll_from_bottom);
    let start = end.saturating_sub(feed_viewport);
    fixed.extend_from_slice(&feed_rows[start..end]);
    if ring.scroll_from_bottom > 0 && fixed.len() > 2 {
        let last = fixed.len() - 1;
        fixed[last] = p.amber(&format!(
            "  [scrolled +{} lines — PgDn / End for bottom]",
            ring.scroll_from_bottom
        ));
    }
    fixed
}

fn render_ring_right_pane(
    ring: &RingTabState,
    w: usize,
    viewport_rows: usize,
    p: &Palette,
    b: &BoxChars,
) -> Vec<String> {
    let mut out = Vec::new();
    let content_w = w.saturating_sub(2).max(12);

    if let Some(pending) = &ring.pending_approval {
        let is_strict = pending.tier == Tier::Strict;
        let hdr = if is_strict {
            p.red("APPROVAL (STRICT — type /send)")
        } else {
            p.amber("APPROVAL (CONFIRM — Ctrl+Y/N)")
        };
        out.push(fit_line(&format!(" {hdr}"), w, b.ellipsis));
        out.push(p.border(&b.h.repeat(w)));
        out.push(fit_line(
            &format!(
                " {}  {}",
                p.bold_white(&sanitize_terminal_text(&pending.tool)),
                p.muted(&sanitize_terminal_text(&pending.id))
            ),
            w,
            b.ellipsis,
        ));
        for line in wrap_plain_text(&sanitize_terminal_text(&pending.summary), content_w) {
            out.push(fit_line(&format!(" {}", p.silver(&line)), w, b.ellipsis));
        }

        let preview_text = format_ring_preview_text(pending);
        for raw_line in sanitize_multiline_text(&preview_text).lines() {
            if out.len() + 2 >= viewport_rows {
                out.push(fit_line(&p.muted("  … preview truncated"), w, b.ellipsis));
                break;
            }
            for wrapped in wrap_plain_text(raw_line, content_w) {
                out.push(fit_line(&format!(" {}", p.silver(&wrapped)), w, b.ellipsis));
            }
        }
        return out;
    }

    out.push(fit_line(
        &format!(" {}", p.muted("RESULT & UNDO")),
        w,
        b.ellipsis,
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(status) = &ring.done_status {
        out.push(fit_line(
            &format!(" Status: {}", p.bold_white(&sanitize_terminal_text(status))),
            w,
            b.ellipsis,
        ));
    }
    if let Some(summary) = &ring.done_summary {
        for raw_line in sanitize_multiline_text(summary).lines() {
            for wrapped in wrap_plain_text(raw_line, content_w) {
                if out.len() + 3 >= viewport_rows {
                    break;
                }
                out.push(fit_line(&format!(" {}", p.white(&wrapped)), w, b.ellipsis));
            }
        }
    }
    if !ring.done_remaining.is_empty() && out.len() + 2 < viewport_rows {
        out.push(fit_line(
            &format!(" {}", p.amber("not done:")),
            w,
            b.ellipsis,
        ));
        for rem in &ring.done_remaining {
            if out.len() + 2 >= viewport_rows {
                break;
            }
            out.push(fit_line(
                &format!("  - {}", sanitize_terminal_text(rem)),
                w,
                b.ellipsis,
            ));
        }
    }

    if out.len() + 2 < viewport_rows {
        out.push(fit_line(
            &format!(
                " {}",
                p.muted(&format!("Undoable ({}):", ring.undo_journals.len()))
            ),
            w,
            b.ellipsis,
        ));
        if ring.undo_journals.is_empty() {
            out.push(fit_line(&format!("  {}", p.muted("none")), w, b.ellipsis));
        } else {
            for j in &ring.undo_journals {
                if out.len() >= viewport_rows {
                    break;
                }
                let line = format!(
                    "  {} · {} ({})",
                    sanitize_terminal_text(&j.journal_id),
                    sanitize_terminal_text(&j.label),
                    j.op_count
                );
                out.push(fit_line(&p.silver(&line), w, b.ellipsis));
            }
        }
    }
    out
}

fn format_ring_preview_text(pending: &crate::tui::client::RingApprovalPayload) -> String {
    let kind = pending
        .preview
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match kind {
        "file_ops" => {
            if let Ok(fp) = serde_json::from_value::<FileOpsPreview>(pending.preview.clone()) {
                return format_file_ops_preview(&fp, false, &HashSet::new());
            }
        }
        "email" => return format_email_preview(&pending.preview),
        "memory" => {
            let k = pending.preview["mem_kind"].as_str().unwrap_or("");
            let key = pending.preview["key"].as_str().unwrap_or("");
            let val = pending.preview["value"].as_str().unwrap_or("");
            return format!("kind: {k}\nkey:  {key}\nval:  {val}");
        }
        "undo" => {
            let jid = pending.preview["journal_id"].as_str().unwrap_or("");
            let ops = pending.preview["op_count"].as_u64().unwrap_or(0);
            let label = pending.preview["label"].as_str().unwrap_or("");
            return format!("journal: {jid}\nops:     {ops}\nlabel:   {label}");
        }
        _ => {}
    }
    serde_json::to_string_pretty(&pending.preview).unwrap_or_else(|_| pending.summary.clone())
}

fn render_transcript_entry(
    entry: &TranscriptEntry,
    w: usize,
    out: &mut Vec<String>,
    p: &Palette,
    b: &BoxChars,
) {
    match entry {
        TranscriptEntry::User { bot_id, text } => {
            let prefix = format!("{} ", p.cyan(&format!("you -> {bot_id}:")));
            for (idx, line) in wrap_plain_text(text, w.saturating_sub(4))
                .into_iter()
                .enumerate()
            {
                if idx == 0 {
                    out.push(format!("  {prefix}{}", p.bold_white(&line)));
                } else {
                    out.push(format!("    {}", p.bold_white(&line)));
                }
            }
        }
        TranscriptEntry::Assistant {
            bot_id,
            text,
            streaming,
            tool_calls,
            approvals,
            artifacts,
            done_meta,
            error,
        } => {
            let badge = if *streaming {
                p.amber("STREAMING")
            } else {
                p.silver("DONE")
            };
            out.push(format!(
                "  {} {} [{badge}]",
                p.cyan(b.diamond),
                p.bold_white(bot_id)
            ));
            for tc in tool_calls {
                let line = format!(
                    "    {} {} {}",
                    p.cyan("[TOOL]"),
                    p.white(&tc.name),
                    p.muted(&tc.args_preview)
                );
                out.push(fit_line(&line, w, b.ellipsis));
            }
            if !text.is_empty() {
                for wrapped in wrap_plain_text(text, w.saturating_sub(4)) {
                    out.push(format!("    {}", p.silver(&wrapped)));
                }
            }
            for card in approvals {
                let card_w = w.saturating_sub(6).max(20);
                let inner_w = card_w.saturating_sub(4);
                let status_str = match card.state {
                    ApprovalCardState::Pending => {
                        p.amber("PENDING — Ctrl+Y Allow / Ctrl+N Deny (default: Deny)")
                    }
                    ApprovalCardState::Submitting => p.cyan("SUBMITTING DECISION..."),
                    ApprovalCardState::Allowed => p.green("DECISION: ALLOWED"),
                    ApprovalCardState::Denied => p.red("DECISION: DENIED"),
                    ApprovalCardState::Cancelled => p.muted("CANCELLED"),
                };
                out.push(format!(
                    "    {}",
                    p.amber(&format!("{}{}{}", b.tl, b.h.repeat(card_w - 2), b.tr))
                ));
                let title = format!(
                    "APPROVAL REQUIRED {} {} ({})",
                    b.dot,
                    sanitize_terminal_text(&card.request.tool),
                    sanitize_terminal_text(&card.request.id)
                );
                out.push(format!(
                    "    {} {} {}",
                    p.amber(b.v),
                    fit_line(&p.bold_white(&title), inner_w, b.ellipsis),
                    p.amber(b.v)
                ));
                let args_s = format!(
                    "risk={}  args={}",
                    sanitize_terminal_text(&card.request.risk),
                    sanitize_terminal_text(&card.request.args.to_string())
                );
                for wrapped_arg in wrap_plain_text(&args_s, inner_w).into_iter().take(3) {
                    out.push(format!(
                        "    {} {} {}",
                        p.amber(b.v),
                        fit_line(&p.muted(&wrapped_arg), inner_w, b.ellipsis),
                        p.amber(b.v)
                    ));
                }
                out.push(format!(
                    "    {} {} {}",
                    p.amber(b.v),
                    fit_line(&status_str, inner_w, b.ellipsis),
                    p.amber(b.v)
                ));
                out.push(format!(
                    "    {}",
                    p.amber(&format!("{}{}{}", b.bl, b.h.repeat(card_w - 2), b.br))
                ));
            }
            for art in artifacts {
                let art_id = sanitize_terminal_text(&art.id);
                let line1 = format!(
                    "    {} {} ({}) {}",
                    p.green("[ARTIFACT]"),
                    p.bold_white(&art_id),
                    format_kind(&art.kind),
                    p.silver(&sanitize_terminal_text(&art.path))
                );
                let line2 = format!(
                    "      {}  {}  (or [4] Artifacts -> Enter)",
                    p.muted(&format!(
                        "sha256:{}",
                        art.sha256.chars().take(12).collect::<String>()
                    )),
                    p.cyan(&format!("/save {art_id}"))
                );
                out.push(fit_line(&line1, w, b.ellipsis));
                out.push(fit_line(&line2, w, b.ellipsis));
            }
            if let Some(meta) = done_meta {
                out.push(format!("    {}", p.muted(&format!("[{meta}]"))));
            }
            if let Some(err) = error {
                for line in wrap_plain_text(err, w.saturating_sub(6)) {
                    out.push(format!("    {}", p.red(&format!("[ERROR] {line}"))));
                }
            }
        }
        TranscriptEntry::System { level, text } => {
            for wrapped in wrap_plain_text(text, w.saturating_sub(4)) {
                out.push(format!(
                    "  {} {}",
                    p.level(*level, b.dot),
                    p.level(*level, &wrapped)
                ));
            }
        }
        TranscriptEntry::Block {
            title,
            level,
            lines,
        } => {
            out.push(format!("  {}", p.level(*level, title)));
            for line in lines {
                for wrapped in wrap_plain_text(line, w.saturating_sub(4)) {
                    out.push(format!("    {}", p.silver(&wrapped)));
                }
            }
        }
    }
}

fn render_knowledge_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("KNOWLEDGE BASE & OCR EVIDENCE"),
        p.muted("(S Search · I Ingest)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(err) = &state.kb_status_error {
        out.push(format!(" {}", p.red(&format!("KB status error: {err}"))));
    } else if let Some(kb) = &state.kb_status {
        out.push(format!(
            " Mode: {}  {}  Docs: {}  {}  Chunks: {}  {}  Vectors: {}  {}  Needs Review: {}",
            p.cyan(&kb.kb_mode),
            p.border(b.v),
            p.bold_white(&kb.doc_count.to_string()),
            p.border(b.v),
            p.white(&kb.chunk_count.to_string()),
            p.border(b.v),
            p.white(&kb.vector_count.to_string()),
            p.border(b.v),
            if kb.requires_review_count > 0 {
                p.amber(&kb.requires_review_count.to_string())
            } else {
                p.green("0")
            }
        ));
    } else {
        out.push(format!(" {}", p.muted("Loading KB status...")));
    }

    if let Some(last_ing) = &state.kb_last_ingest {
        out.push(format!(" {}", p.silver(&sanitize_terminal_text(last_ing))));
    }
    if let Some(err) = &state.kb_search_error {
        out.push(format!(" {}", p.red(&format!("Search error: {err}"))));
    }
    let query_label = if state.kb_searching {
        "Searching...".to_owned()
    } else if state.kb_query.is_empty() {
        "Press S to search local KB or I to ingest a document/directory.".to_owned()
    } else {
        format!(
            "Query: \"{}\" ({} hit(s))",
            sanitize_terminal_text(&state.kb_query),
            state.kb_hits.len()
        )
    };
    out.push(format!(" {}", p.cyan(&query_label)));
    out.push(p.border(&b.h.repeat(w)));

    let list_budget = body_rows.saturating_sub(out.len());
    if state.kb_hits.is_empty() {
        out.push(format!(" {}", p.muted("No search hits loaded yet.")));
        return;
    }

    let start = state.kb_selected.saturating_sub(list_budget / 4);
    for (idx, hit) in state.kb_hits.iter().enumerate().skip(start) {
        if out.len() >= body_rows {
            break;
        }
        let selected = idx == state.kb_selected;
        let page = hit
            .page
            .map(|n| format!("p.{n}"))
            .unwrap_or_else(|| "p.-".to_owned());
        let review = if hit.requires_review {
            " [NEEDS REVIEW]"
        } else {
            ""
        };
        let head = format!(
            " {} [{}] {} ({}) score={:.4}{}",
            if selected { ">" } else { " " },
            idx + 1,
            sanitize_terminal_text(&hit.source_path),
            page,
            hit.score,
            review
        );
        out.push(if selected {
            p.selected_row(&fit_line(&head, w, b.ellipsis))
        } else if hit.requires_review {
            p.amber(&head)
        } else {
            p.bold_white(&head)
        });
        if out.len() < body_rows {
            let excerpt = sanitize_terminal_text(&hit.text);
            for wrapped in wrap_plain_text(&excerpt, w.saturating_sub(6))
                .into_iter()
                .take(2)
            {
                if out.len() >= body_rows {
                    break;
                }
                out.push(format!("     {}", p.silver(&wrapped)));
            }
        }
    }
}

fn render_approvals_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("OPERATOR APPROVAL QUEUE"),
        p.muted("(Up/Down Select · Y/Enter Allow · N Deny)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(err) = &state.approvals_error {
        out.push(format!(
            " {}",
            p.red(&format!("Approvals query error: {err}"))
        ));
    } else if state.pending_approvals.is_empty() {
        out.push(format!(
            " {}",
            p.green("Queue empty: no consequential tool calls waiting for approval.")
        ));
    } else {
        for (idx, item) in state.pending_approvals.iter().enumerate() {
            if out.len() + 2 >= body_rows {
                break;
            }
            let selected = idx == state.approval_selected;
            let submitting = state.submitting_approvals.contains(&item.id);
            let strict_note = if is_ring_strict_approval(item) {
                " [STRICT: type /send in [8] Ring; y disabled]"
            } else {
                ""
            };
            let head = format!(
                " {} {}  tool={}  risk={}{}{}",
                if selected { ">" } else { " " },
                sanitize_terminal_text(&item.id),
                sanitize_terminal_text(&item.tool),
                sanitize_terminal_text(&item.risk),
                if submitting { " [SUBMITTING]" } else { "" },
                strict_note
            );
            out.push(if selected {
                p.selected_row(&fit_line(&head, w, b.ellipsis))
            } else {
                p.amber(&head)
            });
            let args = format!(
                "     args: {}",
                sanitize_terminal_text(&item.args.to_string())
            );
            out.push(fit_line(&p.muted(&args), w, b.ellipsis));
        }
    }

    if out.len() + 3 < body_rows {
        out.push(String::new());
        out.push(format!(
            " {}",
            p.muted("HISTORICAL APPROVALS (FROM AUDIT TRAIL)")
        ));
        out.push(p.border(&b.h.repeat(w)));
        let history = state.approval_history();
        if history.is_empty() {
            out.push(format!(" {}", p.muted("No approval history recorded yet.")));
        } else {
            for row in history {
                if out.len() >= body_rows {
                    break;
                }
                let dec_colored = match row.decision.as_str() {
                    "allowed" => p.green(&row.decision),
                    "denied" | "expired" => p.red(&row.decision),
                    _ => p.amber(&row.decision),
                };
                let line = format!(
                    " {}  {:<12}  {:<18}  {}  {}",
                    p.silver(&row.approval_id),
                    sanitize_terminal_text(&row.tool),
                    dec_colored,
                    p.muted(&row.risk),
                    p.muted(&row.ts)
                );
                out.push(fit_line(&line, w, b.ellipsis));
            }
        }
    }
}

fn render_artifacts_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("REGISTERED ARTIFACTS"),
        p.muted("(Up/Down Select · D/Enter Download to workspace/downloads)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(saved) = &state.artifact_last_saved {
        out.push(format!(" {}", p.green(&sanitize_terminal_text(saved))));
    }
    if let Some(err) = &state.artifacts_error {
        out.push(format!(" {}", p.red(&format!("Artifacts error: {err}"))));
        return;
    }
    if state.artifacts.is_empty() {
        out.push(format!(
            " {}",
            p.muted("No artifacts registered yet. Request an xlsx, docx, or pptx in Chat.")
        ));
        return;
    }

    out.push(
        p.muted("   ID                      Kind   Path                              SHA-256"),
    );
    let list_budget = body_rows.saturating_sub(out.len());
    let start = state.artifact_selected.saturating_sub(list_budget / 2);
    for (idx, art) in state.artifacts.iter().enumerate().skip(start) {
        if out.len() >= body_rows {
            break;
        }
        let selected = idx == state.artifact_selected;
        let row = format!(
            " {} {:<22}  {:<5}  {:<32}  {}",
            if selected { ">" } else { " " },
            sanitize_terminal_text(&art.id),
            format_kind(&art.kind),
            sanitize_terminal_text(&art.path),
            art.sha256.chars().take(16).collect::<String>()
        );
        out.push(if selected {
            p.selected_row(&fit_line(&row, w, b.ellipsis))
        } else {
            fit_line(&p.silver(&row), w, b.ellipsis)
        });
    }
}

fn render_models_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("MODELS & GPU VRAM"),
        p.muted("(Live /api/models snapshot)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(err) = &state.models_error {
        out.push(format!(" {}", p.red(&format!("Models query error: {err}"))));
        return;
    }
    let Some(models) = &state.models else {
        out.push(format!(" {}", p.muted("Loading models snapshot...")));
        return;
    };

    let resident = models
        .model_resident
        .as_deref()
        .map(sanitize_terminal_text)
        .unwrap_or_else(|| "none (unloaded)".to_owned());
    out.push(format!(
        " Resident: {}  {}  Queue Depth: {}",
        p.cyan(&resident),
        p.border(b.v),
        p.white(&models.gpu_queue_depth.to_string())
    ));

    if let (Some(used), Some(total)) = (models.vram_used_mb, models.vram_total_mb) {
        let pct = if total > 0 {
            ((used as f64 / total as f64) * 100.0).round() as usize
        } else {
            0
        };
        let bar_w = w.min(48).saturating_sub(24).max(10);
        let filled = ((pct.min(100) * bar_w) / 100).min(bar_w);
        let bar = format!("[{}{}]", "#".repeat(filled), "-".repeat(bar_w - filled));
        out.push(format!(
            " VRAM: {} {} / {} MiB ({pct}%)",
            p.cyan(&bar),
            used,
            total
        ));
    } else {
        out.push(format!(
            " VRAM: {}",
            p.muted("Unavailable (nvidia-smi not present)")
        ));
    }

    out.push(p.border(&b.h.repeat(w)));
    if models.models.is_empty() {
        out.push(format!(
            " {}",
            p.muted(
                "No GGUF models configured in sovereign.toml ([models.code/reasoning/vision])."
            )
        ));
        return;
    }
    out.push(p.muted("   Model ID                  Role        MMProj  Size       Residency"));
    for m in &models.models {
        if out.len() >= body_rows {
            break;
        }
        let status = if m.resident {
            p.green("RESIDENT")
        } else {
            p.muted("UNLOADED")
        };
        let line = format!(
            "   {:<24}  {:<10}  {:<6}  {:<9}  {}",
            sanitize_terminal_text(&m.id),
            format_role_tag(m.role),
            if m.has_mmproj { "yes" } else { "no" },
            format_bytes(m.size_bytes),
            status
        );
        out.push(fit_line(&line, w, b.ellipsis));
    }
}

fn render_monitor_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("AIR-GAP & NETWORK MONITOR"),
        p.muted("(Live /api/netmon 1s process-tree check)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    if let Some(err) = &state.netmon_error {
        out.push(format!(" {}", p.red(&format!("Netmon error: {err}"))));
        return;
    }
    let Some(net) = &state.netmon else {
        out.push(format!(" {}", p.muted("Loading network monitor...")));
        return;
    };

    let status_label = match &net.net_status {
        NetStatus::Clean => p.green("CLEAN (0 non-loopback sockets)"),
        NetStatus::LanScoped(obs) => p.amber(&format!("LAN ({} approved socket(s))", obs.len())),
        NetStatus::Violation(obs) => {
            p.red(&format!("VIOLATION ({} external socket(s))", obs.len()))
        }
        NetStatus::MonitorError(msg) => {
            p.red(&format!("MONITOR ERROR: {}", sanitize_terminal_text(msg)))
        }
    };
    let sandbox = state
        .status
        .as_ref()
        .and_then(|s| s.sandbox_tier.as_deref())
        .unwrap_or("unknown");
    out.push(format!(
        " Status: {status_label}  {}  Root PID: {}  {}  Sandbox Tier: {}",
        p.border(b.v),
        p.white(&net.root_pid.to_string()),
        p.border(b.v),
        p.cyan(sandbox)
    ));
    out.push(p.border(&b.h.repeat(w)));

    if net.observations.is_empty() {
        out.push(format!(
            " {}",
            p.green("Zero external TCP/UDP sockets observed across daemon process tree.")
        ));
    } else {
        let obs_is_lan = matches!(net.net_status, NetStatus::LanScoped(_));
        out.push(p.muted("   PID     Proto  Local Address              Remote Address"));
        for obs in &net.observations {
            if out.len() >= body_rows {
                break;
            }
            let line = format!(
                "   {:<6}  {:<5}  {:<25}  {}",
                obs.pid,
                sanitize_terminal_text(&obs.protocol),
                sanitize_terminal_text(&obs.local_addr),
                sanitize_terminal_text(&obs.remote_addr)
            );
            let styled = if obs_is_lan {
                p.amber(&line)
            } else {
                p.red(&line)
            };
            out.push(fit_line(&styled, w, b.ellipsis));
        }
    }
}

fn render_audit_tab(
    state: &TuiState,
    out: &mut Vec<String>,
    w: usize,
    body_rows: usize,
    p: &Palette,
    b: &BoxChars,
) {
    out.push(format!(
        " {}  {}",
        p.bold_white("TAMPER-EVIDENT AUDIT TRAIL"),
        p.muted("(V Verify Chain · E Export JSON · Up/Down Scroll)")
    ));
    out.push(p.border(&b.h.repeat(w)));

    let verify_summary = if let Some(err) = &state.audit_verify_error {
        p.red(&format!("Verify error: {err}"))
    } else if let Some(rep) = &state.audit_verify {
        match rep.status {
            AuditVerifyStatus::Verified => p.green(&format!(
                "VERIFIED ({} sequential events)",
                rep.checked_events
            )),
            AuditVerifyStatus::KeyMissing => p.amber(&format!(
                "KEY MISSING ({})",
                rep.error.as_deref().unwrap_or("missing HMAC key")
            )),
            AuditVerifyStatus::Tampered => p.red(&format!(
                "TAMPERED ({})",
                rep.error.as_deref().unwrap_or("hash mismatch")
            )),
            AuditVerifyStatus::IoError => p.red(&format!(
                "IO ERROR ({})",
                rep.error.as_deref().unwrap_or("read error")
            )),
        }
    } else if state.status.as_ref().is_some_and(|s| s.audit_ok) {
        p.green("INCREMENTAL OK (press V for full cryptographic verify)")
    } else {
        p.amber("UNVERIFIED (press V to verify)")
    };
    out.push(format!(
        " Chain: {verify_summary}  {}  Events Loaded: {}",
        p.border(b.v),
        p.white(&state.audit_events.len().to_string())
    ));
    if let Some(err) = &state.audit_error {
        out.push(format!(" {}", p.red(&format!("Audit load error: {err}"))));
        return;
    }
    out.push(p.border(&b.h.repeat(w)));

    if state.audit_events.is_empty() {
        out.push(format!(" {}", p.muted("No audit events loaded yet.")));
        return;
    }

    out.push(
        p.muted("   Seq    Kind                       Timestamp             Hash         Payload"),
    );
    let total = state.audit_events.len();
    let max_offset = total.saturating_sub(1);
    let offset = state.audit_scroll.min(max_offset);
    for ev in state.audit_events.iter().rev().skip(offset) {
        if out.len() >= body_rows {
            break;
        }
        let kind = ev
            .event
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("event");
        let ts_short = ev.ts.chars().take(19).collect::<String>();
        let hash_short = ev.hash.chars().take(10).collect::<String>();
        let payload = sanitize_terminal_text(&ev.event.to_string());
        let line = format!(
            "   #{:<4}  {:<25}  {:<20}  {}  {}",
            ev.seq,
            sanitize_terminal_text(kind),
            ts_short,
            hash_short,
            payload
        );
        out.push(fit_line(&p.silver(&line), w, b.ellipsis));
    }
}

fn render_overlay_line(state: &TuiState, p: &Palette, w: usize, ellipsis: &str) -> String {
    let label = match state.overlay {
        InputOverlay::KbSearch => "KB SEARCH> ",
        InputOverlay::KbIngest => "KB INGEST PATH> ",
        InputOverlay::SetToken => "DAEMON TOKEN> ",
        InputOverlay::None => "",
    };
    let tail_w = w.saturating_sub(label.len() + 20);
    let visible = if state.overlay == InputOverlay::SetToken {
        "*".repeat(state.overlay_input.chars().count().min(tail_w))
    } else {
        tail_fit(&state.overlay_input, tail_w)
    };
    let line = format!(
        " {}{}{}  {}",
        p.cyan(label),
        p.bold_white(&visible),
        p.bold_white("_"),
        p.muted("(Enter submit · Esc cancel)")
    );
    fit_line(&line, w, ellipsis)
}

fn render_hotkey_footer(state: &TuiState, p: &Palette) -> String {
    let items: Vec<(&str, &str)> = if state.overlay != InputOverlay::None {
        vec![("Enter", "Submit"), ("Esc", "Cancel"), ("Ctrl+C", "Quit")]
    } else if state.active_tab == TuiTab::Chat {
        vec![
            ("Enter", "Send/Run"),
            ("Tab", "Switch View"),
            ("Ctrl+B", "Bot"),
            ("PgUp/Dn", "Scroll"),
            ("Esc", "Clear/Stop"),
            ("/help", "Commands"),
            ("Ctrl+C", "Quit"),
        ]
    } else if state.active_tab == TuiTab::Ring {
        vec![
            ("Enter", "Run"),
            ("Ctrl+X", "Cancel"),
            ("u", "Undo"),
            ("PgUp/Dn", "Scroll"),
            ("/send", "Strict Email"),
            ("Ctrl+Y/N", "Confirm"),
            ("Ctrl+C", "Quit"),
        ]
    } else {
        let tab_range = if state.ring.enabled {
            "Tab/1-8"
        } else {
            "Tab/1-7"
        };
        let mut base = vec![
            (tab_range, "View"),
            ("/", "Prompt"),
            ("B", "Bot"),
            ("R", "Refresh"),
        ];
        match state.active_tab {
            TuiTab::Knowledge => {
                base.push(("S", "Search"));
                base.push(("I", "Ingest"));
            }
            TuiTab::Approvals => {
                base.push(("Y", "Allow"));
                base.push(("N", "Deny"));
            }
            TuiTab::Artifacts => base.push(("D", "Download")),
            TuiTab::Audit => {
                base.push(("V", "Verify"));
                base.push(("E", "Export"));
            }
            _ => {}
        }
        base.push(("Q", "Quit"));
        base
    };
    items
        .into_iter()
        .map(|(k, v)| format!("{} {}", p.bold_white(k), p.muted(v)))
        .collect::<Vec<_>>()
        .join("  ")
}

fn tail_fit(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if visible_width(s) <= max_cols {
        return s.to_owned();
    }
    let mut chars: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in s.chars().rev() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > max_cols {
            break;
        }
        chars.push(ch);
        used += cw;
    }
    chars.reverse();
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::client::{DaemonStatusInfo, NetmonInfo};
    use sovereign_types::SocketObservation;

    #[test]
    fn render_lan_scoped_status_and_monitor_tab() {
        let mut state = TuiState::new("http://127.0.0.1:7341", false, "lead", false);
        let obs = SocketObservation {
            pid: 1234,
            protocol: "tcp".to_owned(),
            local_addr: "192.168.1.10:51234".to_owned(),
            remote_addr: "192.168.1.50:587".to_owned(),
        };
        state.status = Some(DaemonStatusInfo {
            model_resident: None,
            model_role: None,
            gpu_queue_depth: 0,
            vram_used_mb: None,
            vram_total_mb: None,
            net_status: NetStatus::LanScoped(vec![obs.clone()]),
            audit_ok: true,
            sandbox_tier: Some("restricted".to_owned()),
            kb_mode: Some("fts".to_owned()),
        });
        state.netmon = Some(NetmonInfo {
            root_pid: 1234,
            net_status: NetStatus::LanScoped(vec![obs.clone()]),
            observations: vec![obs],
        });
        state.active_tab = TuiTab::Monitor;
        let caps = TerminalCaps {
            width: 120,
            height: 30,
            color: false,
            unicode: false,
        };
        let frame = render_frame(&mut state, caps);
        assert!(frame.contains("NET: LAN(1)"), "frame:\n{frame}");
        assert!(frame.contains("LAN (1 approved socket(s))"), "frame:\n{frame}");
        assert!(frame.contains("192.168.1.50:587"), "frame:\n{frame}");
    }
}
