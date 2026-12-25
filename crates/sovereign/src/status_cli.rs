//! Typed `sovereign status` CLI command: queries daemon health, status, and approvals
//! over loopback HTTP without ever auto-starting an embedded daemon.

use crate::cli_output::{
    sanitize_terminal_text, CliExit, JsonErrorEnvelope, TerminalCapabilities, ENVELOPE_VERSION,
};
use crate::config::SovereignConfig;
use crate::daemon_client::{resolve_bearer_token, DaemonClient};
use crate::server::is_strict_approval_request;
use clap::Args;
use console::Style;
use serde::{Deserialize, Serialize};
use sovereign_types::{ModelRole, NetStatus};
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

const WATCH_INTERVAL: Duration = Duration::from_secs(2);
const MIN_RULE_WIDTH: usize = 44;
const MAX_RULE_WIDTH: usize = 80;

const fn default_envelope_version() -> u8 {
    ENVELOPE_VERSION
}

/// CLI flags for `sovereign status`. Status never auto-starts a daemon.
#[derive(Debug, Clone, Default, Args)]
pub struct StatusCliArgs {
    /// Continuously poll daemon status every 2 seconds until Ctrl+C.
    #[arg(long)]
    pub watch: bool,
    /// Emit machine-readable JSON (single line, or NDJSON lines on --watch).
    #[arg(long)]
    pub json: bool,
    /// Attach to an explicit daemon URL (e.g. http://127.0.0.1:7341).
    #[arg(long)]
    pub url: Option<String>,
    /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
    #[arg(long)]
    pub token: Option<String>,
    /// Override target daemon port.
    #[arg(long)]
    pub port: Option<u16>,
    /// Connect only (accepted for CLI symmetry; status never auto-starts a daemon).
    #[arg(long)]
    pub connect_only: bool,
}

/// Versioned machine-readable status snapshot (`v = 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    #[serde(default = "default_envelope_version")]
    pub v: u8,
    pub state: String,
    pub base_url: String,
    pub daemon_health: Option<String>,
    pub version: Option<String>,
    pub instance_id: Option<String>,
    pub mode: Option<String>,
    pub model_resident: Option<String>,
    pub model_role: Option<ModelRole>,
    pub gpu_queue_depth: Option<usize>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub net_status: Option<String>,
    pub audit_ok: Option<bool>,
    pub pending_approvals: Option<usize>,
    pub pending_strict: Option<usize>,
    pub sandbox_tier: Option<String>,
    pub kb_mode: Option<String>,
    pub data_dir: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

impl StatusReport {
    fn base(cfg: &SovereignConfig, base_url: String) -> Self {
        Self {
            v: ENVELOPE_VERSION,
            state: "offline".to_owned(),
            base_url,
            daemon_health: None,
            version: None,
            instance_id: None,
            mode: None,
            model_resident: None,
            model_role: None,
            gpu_queue_depth: None,
            vram_used_mb: None,
            vram_total_mb: None,
            net_status: None,
            audit_ok: None,
            pending_approvals: None,
            pending_strict: None,
            sandbox_tier: None,
            kb_mode: Some(cfg.kb_mode().to_owned()),
            data_dir: cfg.data_dir.display().to_string(),
            error_code: None,
            error_message: None,
        }
    }
}

fn resolve_base_url(cfg: &SovereignConfig, args: &StatusCliArgs) -> String {
    if let Some(ref explicit) = args.url {
        let trimmed = explicit.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let port = args.port.unwrap_or(cfg.port);
    let host = cfg.bind_host.trim();
    let target_host = match host {
        "" | "0.0.0.0" => "127.0.0.1",
        "::" | "[::]" => "[::1]",
        other if other.contains(':') && !other.starts_with('[') => {
            return format!("http://[{other}]:{port}");
        }
        other => other,
    };
    format!("http://{target_host}:{port}")
}

/// Probe `/api/health`, `/api/status`, and `/api/approvals` without starting a daemon.
pub async fn collect_status_report(cfg: &SovereignConfig, args: &StatusCliArgs) -> StatusReport {
    let base_url = resolve_base_url(cfg, args);
    let mut report = StatusReport::base(cfg, base_url.clone());
    let token = resolve_bearer_token(cfg, args.token.as_deref());
    let has_token = !token.is_empty();

    let client = match DaemonClient::new(&base_url, token) {
        Ok(c) => c,
        Err(err) => {
            report.state = "error".to_owned();
            report.error_code = Some(err.code);
            report.error_message = Some(err.message);
            return report;
        }
    };

    // Call /api/health first so instance_id, version, and mode are captured even if /api/status returns 401.
    match client.fetch_health().await {
        Ok(health) => {
            report.daemon_health = Some(health.status);
            report.version = Some(health.version);
            report.mode = Some(health.mode);
            report.instance_id = health.instance_id;
        }
        Err(err) => {
            if err.is_unauthorized() || err.is_forbidden() {
                report.state = "auth_error".to_owned();
                report.error_code = Some(err.code);
                report.error_message = Some(err.message);
            } else if err.status == 0 && err.code == "connection" {
                report.state = "offline".to_owned();
                if has_token {
                    report.error_code = Some(err.code);
                    report.error_message = Some(err.message);
                } else {
                    report.error_code = Some("no_token".to_owned());
                    report.error_message = Some(format!(
                        "daemon offline and no token at {} ({})",
                        cfg.token_path().display(),
                        err.message
                    ));
                }
            } else {
                report.state = "error".to_owned();
                report.error_code = Some(err.code);
                report.error_message = Some(err.message);
            }
            return report;
        }
    }

    match client.fetch_status().await {
        Ok(status) => {
            report.model_resident = status.model_resident;
            report.model_role = status.model_role;
            report.gpu_queue_depth = Some(status.gpu_queue_depth);
            report.vram_used_mb = status.vram_used_mb;
            report.vram_total_mb = status.vram_total_mb;
            report.audit_ok = Some(status.audit_ok);
            report.sandbox_tier = status.sandbox_tier;
            if let Some(kb) = status.kb_mode {
                report.kb_mode = Some(kb);
            }

            let mut degraded_code: Option<&'static str> = None;
            let mut degraded_reasons = Vec::new();

            if !status.audit_ok {
                degraded_code = Some("audit_tampered");
                degraded_reasons.push("audit hash chain verification failed".to_owned());
            }

            match status.net_status {
                NetStatus::Clean => {
                    report.net_status = Some("air-gapped".to_owned());
                }
                NetStatus::LanScoped(_) => {
                    report.net_status = Some("LAN-scoped".to_owned());
                }
                NetStatus::Violation(_) => {
                    report.net_status = Some("VIOLATION".to_owned());
                    if degraded_code.is_none() {
                        degraded_code = Some("net_violation");
                    }
                    degraded_reasons.push("non-loopback network violation detected".to_owned());
                }
                NetStatus::MonitorError(msg) => {
                    report.net_status = Some("monitor_error".to_owned());
                    if degraded_code.is_none() {
                        degraded_code = Some("net_monitor_error");
                    }
                    degraded_reasons.push(format!("network monitor error: {msg}"));
                }
            }

            if let Some(code) = degraded_code {
                report.state = "degraded".to_owned();
                report.error_code = Some(code.to_owned());
                report.error_message = Some(degraded_reasons.join("; "));
            } else {
                report.state = "online".to_owned();
            }
        }
        Err(err) => {
            if err.is_unauthorized() || err.is_forbidden() {
                report.state = "auth_error".to_owned();
                report.error_code = Some(err.code);
                report.error_message = Some(if !has_token {
                    format!("no bearer token configured ({})", err.message)
                } else {
                    err.message
                });
            } else if err.status == 0 && err.code == "connection" {
                report.state = "offline".to_owned();
                if has_token {
                    report.error_code = Some(err.code);
                    report.error_message = Some(err.message);
                } else {
                    report.error_code = Some("no_token".to_owned());
                    report.error_message = Some(err.message);
                }
            } else {
                report.state = "error".to_owned();
                report.error_code = Some(err.code);
                report.error_message = Some(err.message);
            }
            return report;
        }
    }

    match client.fetch_approvals().await {
        Ok(pending) => {
            let strict_count = pending
                .iter()
                .filter(|req| is_strict_approval_request(req))
                .count();
            report.pending_approvals = Some(pending.len());
            report.pending_strict = Some(strict_count);
        }
        Err(err) => {
            if report.state == "online" {
                report.state = if err.is_unauthorized() || err.is_forbidden() {
                    "auth_error".to_owned()
                } else {
                    "degraded".to_owned()
                };
            }
            if report.error_code.is_none() {
                report.error_code = Some(err.code);
                report.error_message = Some(format!("approvals fetch failed: {}", err.message));
            }
        }
    }

    report
}

/// Map a [`StatusReport`] state to the canonical CLI exit code contract.
pub fn report_exit_code(report: &StatusReport) -> CliExit {
    match report.state.as_str() {
        "online" => CliExit::Ok,
        "offline" => CliExit::Usage,
        "degraded" | "error" | "auth_error" => CliExit::Failed,
        _ => CliExit::Failed,
    }
}

fn model_role_label(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Reasoning => "reasoning",
        ModelRole::Code => "code",
        ModelRole::Vision => "vision",
    }
}

fn paint(text: &str, color: bool, style_fn: impl FnOnce(Style) -> Style) -> String {
    if color {
        style_fn(Style::new().force_styling(true))
            .apply_to(text)
            .to_string()
    } else {
        text.to_owned()
    }
}

fn clean_opt_text(raw: Option<&str>) -> Option<String> {
    raw.map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
}

struct TableRow {
    label: &'static str,
    plain_value: String,
    styled_value: String,
}

impl TableRow {
    fn plain(label: &'static str, value: impl Into<String>) -> Self {
        let v = value.into();
        Self {
            label,
            plain_value: v.clone(),
            styled_value: v,
        }
    }

    fn styled(label: &'static str, value: String, color: bool, style_fn: impl FnOnce(Style) -> Style) -> Self {
        let styled_value = paint(&value, color, style_fn);
        Self {
            label,
            plain_value: value,
            styled_value,
        }
    }
}

/// Render a human-readable aligned status table with sanitization, unicode width alignment,
/// ASCII fallback when `!caps.unicode`, and zero ANSI escapes when `!caps.color`.
pub fn format_status_human(report: &StatusReport, caps: &TerminalCapabilities) -> String {
    let color = caps.color;
    let unicode = caps.unicode;
    let none_mark = if unicode { "\u{2014}" } else { "-" };
    let sep_dot = if unicode { " \u{00B7} " } else { " | " };
    let rule_char = if unicode { '\u{2500}' } else { '-' };

    let state_clean = sanitize_terminal_text(&report.state);
    let state_upper = state_clean.to_ascii_uppercase();
    let (marker, state_style): (&str, fn(Style) -> Style) = match state_clean.as_str() {
        "online" => (if unicode { "\u{25CF}" } else { "[*]" }, |s| s.green().bold()),
        "degraded" => (if unicode { "\u{25B2}" } else { "[!]" }, |s| s.yellow().bold()),
        "auth_error" | "error" => (if unicode { "\u{2716}" } else { "[x]" }, |s| s.red().bold()),
        "offline" => (if unicode { "\u{25CB}" } else { "[o]" }, |s| s.dim()),
        _ => (if unicode { "\u{2716}" } else { "[x]" }, |s| s.red().bold()),
    };

    let mut meta_parts = Vec::new();
    if let Some(ver) = clean_opt_text(report.version.as_deref()) {
        meta_parts.push(format!("v{ver}"));
    }
    if let Some(mode) = clean_opt_text(report.mode.as_deref()) {
        meta_parts.push(mode);
    }
    if let Some(health) = clean_opt_text(report.daemon_health.as_deref()) {
        if health != "ok" {
            meta_parts.push(format!("health={health}"));
        }
    }
    let meta_suffix = if meta_parts.is_empty() {
        String::new()
    } else {
        format!("  ({})", meta_parts.join(sep_dot))
    };

    let header_plain = format!("{marker} MAOS Sovereign  {state_upper}{meta_suffix}");
    let header_styled = format!(
        "{} {}  {}{}",
        paint(marker, color, state_style),
        paint("MAOS Sovereign", color, |s| s.bold()),
        paint(&state_upper, color, state_style),
        if meta_suffix.is_empty() {
            String::new()
        } else {
            paint(&meta_suffix, color, |s| s.dim())
        },
    );

    let endpoint = sanitize_terminal_text(&report.base_url);
    let instance_val =
        clean_opt_text(report.instance_id.as_deref()).unwrap_or_else(|| none_mark.to_owned());

    let model_val = match clean_opt_text(report.model_resident.as_deref()) {
        Some(name) => match report.model_role {
            Some(role) => format!("{name} ({})", model_role_label(role)),
            None => name,
        },
        None => match report.model_role {
            Some(role) => format!("none ({})", model_role_label(role)),
            None => "none".to_owned(),
        },
    };

    let vram_val = match (report.vram_used_mb, report.vram_total_mb) {
        (Some(used), Some(total)) => {
            format!("{:.1}/{:.1} GB", used as f64 / 1024.0, total as f64 / 1024.0)
        }
        (Some(used), None) => format!("{:.1} GB used", used as f64 / 1024.0),
        (None, Some(total)) => format!("{:.1} GB total", total as f64 / 1024.0),
        (None, None) => none_mark.to_owned(),
    };

    let queue_val = report
        .gpu_queue_depth
        .map(|q| q.to_string())
        .unwrap_or_else(|| none_mark.to_owned());

    let net_row = match clean_opt_text(report.net_status.as_deref()) {
        Some(ref s) if s == "air-gapped" => {
            TableRow::styled("Network", s.clone(), color, |st| st.green())
        }
        Some(ref s) if s == "LAN-scoped" => {
            TableRow::styled("Network", s.clone(), color, |st| st.yellow())
        }
        Some(ref s) if s == "VIOLATION" => {
            TableRow::styled("Network", s.clone(), color, |st| st.red().bold())
        }
        Some(s) => TableRow::styled("Network", s, color, |st| st.red()),
        None => TableRow::plain("Network", none_mark),
    };

    let audit_row = match report.audit_ok {
        Some(true) => TableRow::styled("Audit", "audit ok".to_owned(), color, |st| st.green()),
        Some(false) => {
            TableRow::styled("Audit", "AUDIT TAMPERED".to_owned(), color, |st| st.red().bold())
        }
        None => TableRow::plain("Audit", none_mark),
    };

    let approvals_row = match report.pending_approvals {
        Some(total) => {
            let strict = report.pending_strict.unwrap_or(0);
            let text = if strict > 0 {
                format!("{total} pending ({strict} strict)")
            } else {
                format!("{total} pending")
            };
            if strict > 0 {
                TableRow::styled("Approvals", text, color, |st| st.yellow().bold())
            } else if total > 0 {
                TableRow::styled("Approvals", text, color, |st| st.yellow())
            } else {
                TableRow::styled("Approvals", text, color, |st| st.green())
            }
        }
        None => TableRow::plain("Approvals", none_mark),
    };

    let kb_val = clean_opt_text(report.kb_mode.as_deref()).unwrap_or_else(|| none_mark.to_owned());
    let sandbox_val =
        clean_opt_text(report.sandbox_tier.as_deref()).unwrap_or_else(|| none_mark.to_owned());
    let data_dir_val = sanitize_terminal_text(&report.data_dir);

    let mut rows = vec![
        TableRow::plain("Endpoint", endpoint),
        TableRow::plain("Instance", instance_val),
        TableRow::plain("Model", model_val),
        TableRow::plain("VRAM", vram_val),
        TableRow::plain("Queue", queue_val),
        net_row,
        audit_row,
        approvals_row,
        TableRow::plain("KB Mode", kb_val),
        TableRow::plain("Sandbox", sandbox_val),
        TableRow::plain("Data Dir", data_dir_val),
    ];

    let err_code = clean_opt_text(report.error_code.as_deref());
    let err_msg = clean_opt_text(report.error_message.as_deref());
    if state_clean != "online" || err_code.is_some() || err_msg.is_some() {
        let error_text = match (err_code, err_msg) {
            (Some(c), Some(m)) => format!("{c}: {m}"),
            (Some(c), None) => c,
            (None, Some(m)) => m,
            (None, None) => state_clean.clone(),
        };
        let err_style: fn(Style) -> Style = match state_clean.as_str() {
            "auth_error" | "error" => |s| s.red().bold(),
            _ => |s| s.yellow(),
        };
        rows.push(TableRow::styled("Error", error_text, color, err_style));
    }

    let label_width = rows
        .iter()
        .map(|row| UnicodeWidthStr::width(row.label))
        .max()
        .unwrap_or(0);
    let max_row_width = rows
        .iter()
        .map(|row| label_width + 2 + UnicodeWidthStr::width(row.plain_value.as_str()))
        .max()
        .unwrap_or(0);
    let rule_width = UnicodeWidthStr::width(header_plain.as_str())
        .max(max_row_width)
        .clamp(MIN_RULE_WIDTH, MAX_RULE_WIDTH);
    let rule: String = std::iter::repeat_n(rule_char, rule_width).collect();

    let mut out = String::new();
    out.push_str(&header_styled);
    out.push('\n');
    out.push_str(&paint(&rule, color, |s| s.dim()));
    out.push('\n');

    for row in rows {
        let pad = label_width.saturating_sub(UnicodeWidthStr::width(row.label));
        let label_padded = format!("{}{}", row.label, " ".repeat(pad));
        out.push_str(&paint(&label_padded, color, |s| s.dim()));
        out.push_str("  ");
        out.push_str(&row.styled_value);
        out.push('\n');
    }

    out
}

fn write_report_frame(
    out: &mut impl Write,
    report: &StatusReport,
    json: bool,
    caps: &TerminalCapabilities,
    is_redraw: bool,
) -> io::Result<()> {
    if json {
        let line = serde_json::to_string(report)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writeln!(out, "{line}")?;
    } else {
        if is_redraw {
            if caps.stdout_tty && caps.color {
                write!(out, "\x1b[2J\x1b[H")?;
            } else {
                writeln!(out)?;
            }
        }
        write!(out, "{}", format_status_human(report, caps))?;
    }
    out.flush()
}

/// Entrypoint for `sovereign status`.
pub async fn run_status_cli(cfg: &SovereignConfig, args: StatusCliArgs) -> ExitCode {
    let caps = TerminalCapabilities::detect();

    if !args.watch {
        let report = collect_status_report(cfg, &args).await;
        let mut stdout = io::stdout().lock();
        if let Err(err) = write_report_frame(&mut stdout, &report, args.json, &caps, false) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                return CliExit::Ok.to_exit_code();
            }
            if args.json {
                let env = JsonErrorEnvelope::new("output_error", err.to_string(), None);
                if let Ok(line) = env.to_json_line() {
                    let _ = writeln!(io::stderr(), "{line}");
                }
            } else {
                let _ = writeln!(io::stderr(), "status output error: {err}");
            }
            return CliExit::Failed.to_exit_code();
        }
        return report_exit_code(&report).to_exit_code();
    }

    let mut interval = tokio::time::interval(WATCH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut first = true;

    loop {
        tokio::select! {
            _ = async {
                let _ = tokio::signal::ctrl_c().await;
            } => {
                return CliExit::Cancelled.to_exit_code();
            }
            _ = interval.tick() => {
                let report = collect_status_report(cfg, &args).await;
                let mut out = io::stdout().lock();
                if let Err(err) = write_report_frame(&mut out, &report, args.json, &caps, !first) {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        return CliExit::Ok.to_exit_code();
                    }
                    if args.json {
                        let env = JsonErrorEnvelope::new("output_error", err.to_string(), None);
                        if let Ok(line) = env.to_json_line() {
                            let _ = writeln!(io::stderr(), "{line}");
                        }
                    } else {
                        let _ = writeln!(io::stderr(), "status output error: {err}");
                    }
                    return CliExit::Failed.to_exit_code();
                }
                first = false;
            }
        }
    }
}
