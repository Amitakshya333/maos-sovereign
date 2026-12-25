//! Typed Core & Ops CLI commands sharing `daemon_client::core`, `cli_output`,
//! and `terminal_prefs` contracts: `models`, `kb`, `approvals`, `artifacts`,
//! `netmon`, `sessions`, `prefs`, and `bots`.

use crate::bots::BotPublic;
use crate::cli_output::{
    sanitize_multiline_text, sanitize_terminal_text, CliExit, JsonErrorEnvelope,
    TerminalCapabilities, ENVELOPE_VERSION,
};
use crate::config::SovereignConfig;
use crate::daemon_client::core::{
    ApprovalDecisionRequest, ApprovalDecisionResponse, ArtifactPreview, ChatSessionPatch,
    DeleteResponse, IngestReportResponse, KbStatusInfo, LoadModelResponse, ModelsInfo, NetmonInfo,
};
use crate::daemon_client::{resolve_bearer_token, ApiError, DaemonClient};
use crate::server::{
    is_strict_approval_request, mask_tool_arguments, ChatSessionDetail, ChatSessionSummary,
};
use crate::terminal_prefs::{
    MotionMode, ReasoningVisibility, TerminalDensity, TerminalPrefs, ToolActivityMode,
};
use clap::{Args, Subcommand};
use console::Style;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sovereign_types::{ApprovalRequest, Artifact, ArtifactKind, KbHit, ModelRole, NetStatus};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use unicode_width::UnicodeWidthStr;

const fn default_envelope_version() -> u8 {
    ENVELOPE_VERSION
}

/// Versioned success envelope: `{"v":1,"ok":true,"data":{...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonOkEnvelope<T> {
    #[serde(default = "default_envelope_version")]
    pub v: u8,
    pub ok: bool,
    pub data: T,
}

impl<T: Serialize> JsonOkEnvelope<T> {
    pub fn new(data: T) -> Self {
        Self {
            v: ENVELOPE_VERSION,
            ok: true,
            data,
        }
    }

    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Shared connection and output flags across all Core & Ops CLI commands.
#[derive(Debug, Clone, Default, Args)]
pub struct CommonCliArgs {
    /// Emit single-line versioned JSON envelope (`{"v":1,...}`).
    #[arg(long, global = true)]
    pub json: bool,
    /// Attach to an explicit daemon URL (e.g. http://127.0.0.1:7341).
    #[arg(long, global = true)]
    pub url: Option<String>,
    /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
    #[arg(long, global = true)]
    pub token: Option<String>,
    /// Override target daemon port.
    #[arg(long, global = true)]
    pub port: Option<u16>,
    /// Connect only (accepted for CLI symmetry; ops commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI color escapes in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Force ASCII-only formatting in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
}

impl CommonCliArgs {
    pub fn capabilities(&self) -> TerminalCapabilities {
        let mut caps = TerminalCapabilities::detect();
        if self.no_color || self.json {
            caps.color = false;
        }
        if self.ascii {
            caps.unicode = false;
        }
        caps
    }
}

// ============================================================================
// 1. Models CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct ModelsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: ModelsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ModelsAction {
    /// List configured models and current residency/VRAM state.
    List,
    /// Load a configured model into the local runtime by ID.
    Load {
        /// Configured model ID to load.
        id: String,
    },
}

// ============================================================================
// 2. Knowledge Base CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct KbCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: KbAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum KbAction {
    /// Show knowledge base index status and counts.
    Status,
    /// Search the knowledge base.
    Search {
        /// Search query string.
        query: String,
        /// Maximum number of hits to return (1..=100).
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Optional scope filter.
        #[arg(long)]
        scope: Option<String>,
    },
    /// Request daemon-side ingestion of a path inside configured roots.
    Ingest {
        /// File or directory path to ingest.
        path: PathBuf,
    },
}

// ============================================================================
// 3. Approvals CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct ApprovalsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: ApprovalsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ApprovalsAction {
    /// List pending approval requests (marking strict/email requests).
    List,
    /// Resolve a pending approval request after checking live daemon state.
    Decide {
        /// Approval request ID.
        id: String,
        /// Approve the request (strict/`email_send` requires interactive TTY + exact `send`).
        #[arg(long, conflicts_with = "deny")]
        allow: bool,
        /// Deny the request.
        #[arg(long, conflicts_with = "allow")]
        deny: bool,
    },
}

/// Outcome of a live-checked approval decision attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Decided(ApprovalDecisionResponse),
    /// Blocked before POST (e.g. non-TTY strict approval or confirmation mismatch).
    Denied { code: String, message: String },
    /// Lookup or transport error.
    Error {
        code: String,
        message: String,
        status: Option<u16>,
        exit: CliExit,
    },
}

// ============================================================================
// 4. Artifacts CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct ArtifactsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: ArtifactsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ArtifactsAction {
    /// List generated artifacts visible to the caller.
    List,
    /// Preview bounded text content of an artifact safely in the terminal.
    Preview {
        /// Artifact ID.
        id: String,
        /// Maximum number of characters to read.
        #[arg(long, default_value_t = 4000)]
        max_chars: usize,
    },
    /// Download an artifact atomically to a local output path.
    Download {
        /// Artifact ID.
        id: String,
        /// Destination file path.
        #[arg(long)]
        out: PathBuf,
    },
}

// ============================================================================
// 5. Netmon CLI
// ============================================================================

#[derive(Debug, Clone, Default, Args)]
pub struct NetmonCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
}

// ============================================================================
// 6. Sessions CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct SessionsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: SessionsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum SessionsAction {
    /// List persisted chat sessions.
    List {
        /// Maximum number of sessions to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Optional search filter.
        #[arg(long)]
        q: Option<String>,
        /// Optional archive filter (`true`, `false`, or `all`).
        #[arg(long)]
        archived: Option<String>,
    },
    /// Show full details and messages for one chat session.
    Show {
        /// Session ID.
        id: String,
    },
    /// Update metadata on an existing chat session.
    Patch {
        /// Session ID.
        id: String,
        /// New session title.
        #[arg(long)]
        title: Option<String>,
        /// Pin or unpin the session.
        #[arg(long)]
        pinned: Option<bool>,
        /// Archive or unarchive the session.
        #[arg(long)]
        archived: Option<bool>,
    },
    /// Delete a chat session by ID.
    Delete {
        /// Session ID.
        id: String,
    },
}

// ============================================================================
// 7. Terminal Prefs CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct PrefsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: PrefsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum PrefsAction {
    /// Display current terminal preferences (`<data_dir>/terminal_prefs.json`).
    Show,
    /// Atomically update one preference key (`theme`, `density`, `motion`, `mouse`, etc.).
    Set {
        /// Preference key name.
        key: String,
        /// New preference value.
        value: String,
    },
}

// ============================================================================
// 8. Bots CLI
// ============================================================================

#[derive(Debug, Clone, Args)]
pub struct BotsCliArgs {
    #[command(flatten)]
    pub common: CommonCliArgs,
    #[command(subcommand)]
    pub action: BotsAction,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BotsAction {
    /// List available bot personas configured on the daemon.
    List,
}

// ============================================================================
// Shared connection, output, and formatting helpers
// ============================================================================

fn resolve_base_url(cfg: &SovereignConfig, common: &CommonCliArgs) -> String {
    if let Some(ref explicit) = common.url {
        let trimmed = explicit.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let port = common.port.unwrap_or(cfg.port);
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

fn build_client(cfg: &SovereignConfig, common: &CommonCliArgs) -> Result<DaemonClient, ApiError> {
    let base_url = resolve_base_url(cfg, common);
    let token = resolve_bearer_token(cfg, common.token.as_deref());
    DaemonClient::new(&base_url, token)
}

fn api_error_exit(err: &ApiError) -> CliExit {
    if (err.status == 0 && err.code == "connection")
        || err.is_ring_disabled()
        || err.is_code_disabled()
        || err.is_vault_disabled()
    {
        CliExit::Usage
    } else {
        CliExit::Failed
    }
}

fn emit_json_ok<T: Serialize>(data: &T) -> ExitCode {
    match JsonOkEnvelope::new(data).to_json_line() {
        Ok(line) => {
            let mut stdout = io::stdout().lock();
            if let Err(err) = writeln!(stdout, "{line}").and_then(|()| stdout.flush()) {
                if err.kind() == io::ErrorKind::BrokenPipe {
                    return CliExit::Ok.to_exit_code();
                }
                let _ = writeln!(io::stderr(), "output error: {err}");
                return CliExit::Failed.to_exit_code();
            }
            CliExit::Ok.to_exit_code()
        }
        Err(err) => {
            let _ = writeln!(io::stderr(), "serialize error: {err}");
            CliExit::Failed.to_exit_code()
        }
    }
}

fn emit_json_ok_with_exit<T: Serialize>(data: &T, exit: CliExit) -> ExitCode {
    let code = emit_json_ok(data);
    if code == CliExit::Ok.to_exit_code() {
        exit.to_exit_code()
    } else {
        code
    }
}

fn emit_error(
    json: bool,
    code: impl Into<String>,
    message: impl Into<String>,
    status: Option<u16>,
    exit: CliExit,
) -> ExitCode {
    let code_s = code.into();
    let msg_s = message.into();
    if json {
        let env = JsonErrorEnvelope::new(code_s, msg_s, status);
        if let Ok(line) = env.to_json_line() {
            let mut stdout = io::stdout().lock();
            if let Err(err) = writeln!(stdout, "{line}").and_then(|()| stdout.flush()) {
                if err.kind() != io::ErrorKind::BrokenPipe {
                    let _ = writeln!(io::stderr(), "output error: {err}");
                }
            }
        }
    } else {
        let safe_code = sanitize_terminal_text(&code_s);
        let safe_msg = sanitize_terminal_text(&msg_s);
        let _ = writeln!(io::stderr(), "error ({safe_code}): {safe_msg}");
    }
    exit.to_exit_code()
}

fn emit_api_error(json: bool, err: &ApiError) -> ExitCode {
    let exit = api_error_exit(err);
    if json {
        let env = err.to_json_envelope();
        if let Ok(line) = env.to_json_line() {
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
        }
        return exit.to_exit_code();
    }
    emit_error(
        false,
        err.code.clone(),
        err.message.clone(),
        (err.status != 0).then_some(err.status),
        exit,
    )
}

fn emit_human(text: &str) -> ExitCode {
    let mut stdout = io::stdout().lock();
    if let Err(err) = write!(stdout, "{text}").and_then(|()| stdout.flush()) {
        if err.kind() == io::ErrorKind::BrokenPipe {
            return CliExit::Ok.to_exit_code();
        }
        let _ = writeln!(io::stderr(), "output error: {err}");
        return CliExit::Failed.to_exit_code();
    }
    CliExit::Ok.to_exit_code()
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

fn rule_line(unicode: bool, width: usize) -> String {
    let ch = if unicode { '\u{2500}' } else { '-' };
    std::iter::repeat_n(ch, width.clamp(24, 80)).collect()
}

fn none_placeholder(unicode: bool) -> &'static str {
    if unicode {
        "\u{2014}"
    } else {
        "-"
    }
}

fn model_role_label(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Reasoning => "reasoning",
        ModelRole::Code => "code",
        ModelRole::Vision => "vision",
    }
}

fn artifact_kind_label(kind: &ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Xlsx => "xlsx",
        ArtifactKind::Docx => "docx",
        ArtifactKind::Pptx => "pptx",
        ArtifactKind::Png => "png",
        ArtifactKind::Text => "text",
    }
}

fn density_label(density: TerminalDensity) -> &'static str {
    match density {
        TerminalDensity::Compact => "compact",
        TerminalDensity::Comfortable => "comfortable",
    }
}

fn motion_label(motion: MotionMode) -> &'static str {
    match motion {
        MotionMode::Auto => "auto",
        MotionMode::Full => "full",
        MotionMode::Reduced => "reduced",
    }
}

fn reasoning_label(r: ReasoningVisibility) -> &'static str {
    match r {
        ReasoningVisibility::Off => "off",
        ReasoningVisibility::On => "on",
    }
}

fn tool_activity_label(t: ToolActivityMode) -> &'static str {
    match t {
        ToolActivityMode::Off => "off",
        ToolActivityMode::Summary => "summary",
        ToolActivityMode::Full => "full",
    }
}

fn format_vram(used_mb: Option<u64>, total_mb: Option<u64>, unicode: bool) -> String {
    match (used_mb, total_mb) {
        (Some(u), Some(t)) => format!("{:.1}/{:.1} GB", u as f64 / 1024.0, t as f64 / 1024.0),
        (Some(u), None) => format!("{:.1} GB used", u as f64 / 1024.0),
        (None, Some(t)) => format!("{:.1} GB total", t as f64 / 1024.0),
        (None, None) => none_placeholder(unicode).to_owned(),
    }
}

fn format_kv_table(
    title: &str,
    rows: &[(&str, String)],
    caps: &TerminalCapabilities,
) -> String {
    let label_width = rows
        .iter()
        .map(|(k, _)| UnicodeWidthStr::width(*k))
        .max()
        .unwrap_or(0);
    let max_width = rows
        .iter()
        .map(|(_, v)| label_width + 2 + UnicodeWidthStr::width(v.as_str()))
        .max()
        .unwrap_or(0)
        .max(UnicodeWidthStr::width(title));

    let mut out = String::new();
    out.push_str(&paint(title, caps.color, |s| s.bold()));
    out.push('\n');
    out.push_str(&paint(&rule_line(caps.unicode, max_width), caps.color, |s| {
        s.dim()
    }));
    out.push('\n');
    for (k, v) in rows {
        let pad = label_width.saturating_sub(UnicodeWidthStr::width(*k));
        let key_padded = format!("{k}{}", " ".repeat(pad));
        out.push_str(&paint(&key_padded, caps.color, |s| s.dim()));
        out.push_str("  ");
        out.push_str(v);
        out.push('\n');
    }
    out
}

fn format_net_status(status: &NetStatus) -> (&'static str, Option<String>) {
    match status {
        NetStatus::Clean => ("air-gapped", None),
        NetStatus::LanScoped(obs) => ("LAN-scoped", Some(format!("{} socket(s)", obs.len()))),
        NetStatus::Violation(obs) => ("VIOLATION", Some(format!("{} socket(s)", obs.len()))),
        NetStatus::MonitorError(msg) => ("monitor_error", Some(sanitize_terminal_text(msg))),
    }
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let tmp_path = PathBuf::from(tmp_os);
    let res = (|| -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

// ============================================================================
// Human formatters (public for direct unit/integration testing)
// ============================================================================

pub fn format_models_human(info: &ModelsInfo, caps: &TerminalCapabilities) -> String {
    let none = none_placeholder(caps.unicode);
    let resident = info
        .model_resident
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let role = info
        .model_role
        .map(model_role_label)
        .unwrap_or(none)
        .to_owned();
    let mut out = format_kv_table(
        "Models",
        &[
            ("Resident", resident),
            ("Role", role),
            ("Queue", info.gpu_queue_depth.to_string()),
            ("VRAM", format_vram(info.vram_used_mb, info.vram_total_mb, caps.unicode)),
            ("Configured", info.models.len().to_string()),
        ],
        caps,
    );
    if !info.models.is_empty() {
        out.push('\n');
        for m in &info.models {
            let id = sanitize_terminal_text(&m.id);
            let m_role = model_role_label(m.role);
            let size = m
                .size_bytes
                .map(|b| format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0)))
                .unwrap_or_else(|| none.to_owned());
            let mut flags = Vec::new();
            if m.resident {
                flags.push("resident");
            }
            if m.available {
                flags.push("available");
            } else {
                flags.push("unavailable");
            }
            if m.has_mmproj {
                flags.push("vision");
            }
            if m.supports_thinking {
                flags.push("thinking");
            }
            let flag_str = flags.join(",");
            let line = format!("  {id}  [{m_role}]  {size}  ({flag_str})");
            out.push_str(&paint(&line, caps.color, |s| {
                if m.resident {
                    s.green().bold()
                } else if !m.available {
                    s.yellow()
                } else {
                    s
                }
            }));
            if let Some(ref reason) = m.missing_reason {
                let safe_reason = sanitize_terminal_text(reason);
                if !safe_reason.is_empty() {
                    out.push_str(&format!("  - {safe_reason}"));
                }
            }
            out.push('\n');
        }
    }
    out
}

pub fn format_model_loaded_human(resp: &LoadModelResponse, caps: &TerminalCapabilities) -> String {
    let id = sanitize_terminal_text(&resp.model.id);
    let role = resp
        .model_role
        .map(model_role_label)
        .unwrap_or_else(|| model_role_label(resp.model.role));
    let resident = resp
        .model_resident
        .as_deref()
        .map(sanitize_terminal_text)
        .unwrap_or_else(|| id.clone());
    format_kv_table(
        "Model Loaded",
        &[
            ("OK", resp.ok.to_string()),
            ("Model", id),
            ("Resident", resident),
            ("Role", role.to_owned()),
        ],
        caps,
    )
}

pub fn format_kb_status_human(info: &KbStatusInfo, caps: &TerminalCapabilities) -> String {
    format_kv_table(
        "Knowledge Base",
        &[
            ("Mode", sanitize_terminal_text(&info.kb_mode)),
            ("Documents", info.doc_count.to_string()),
            ("Chunks", info.chunk_count.to_string()),
            ("Vectors", info.vector_count.to_string()),
            ("Needs Review", info.requires_review_count.to_string()),
        ],
        caps,
    )
}

pub fn format_kb_search_human(query: &str, hits: &[KbHit], caps: &TerminalCapabilities) -> String {
    let safe_query = sanitize_terminal_text(query);
    let mut out = format!(
        "{} ({} hit(s))\n{}\n",
        paint(&format!("KB Search: {safe_query}"), caps.color, |s| s.bold()),
        hits.len(),
        paint(&rule_line(caps.unicode, 48), caps.color, |s| s.dim())
    );
    if hits.is_empty() {
        out.push_str("No matching chunks found.\n");
        return out;
    }
    for (idx, hit) in hits.iter().enumerate() {
        let src = sanitize_terminal_text(&hit.source_path);
        let page = hit
            .page
            .map(|p| format!("page={p}"))
            .unwrap_or_else(|| "page=none".to_owned());
        let review = if hit.requires_review {
            " [NEEDS_REVIEW]"
        } else {
            ""
        };
        let header = format!("[{}] {src} ({page}) score={:.4}{review}", idx + 1, hit.score);
        out.push_str(&paint(&header, caps.color, |s| s.cyan()));
        out.push('\n');
        let text = sanitize_multiline_text(hit.text.trim());
        out.push_str(&text);
        out.push('\n');
    }
    out
}

pub fn format_kb_ingest_human(resp: &IngestReportResponse, caps: &TerminalCapabilities) -> String {
    let mut out = format_kv_table(
        "KB Ingest",
        &[
            ("OK", resp.ok.to_string()),
            ("Ingested", resp.ingested_docs.to_string()),
            ("Needs Review", resp.requires_review_count.to_string()),
            ("Failed", resp.failed_files.len().to_string()),
            ("Warnings", resp.warnings.len().to_string()),
        ],
        caps,
    );
    for fail in &resp.failed_files {
        let path = sanitize_terminal_text(&fail.path.display().to_string());
        let reason = sanitize_terminal_text(&fail.reason);
        out.push_str(&format!("  FAIL {path}: {reason}\n"));
    }
    for warn in &resp.warnings {
        let code = sanitize_terminal_text(&warn.code);
        let path = sanitize_terminal_text(&warn.path.display().to_string());
        let msg = sanitize_terminal_text(&warn.message);
        out.push_str(&format!("  WARN [{code}] {path}: {msg}\n"));
    }
    out
}

pub fn format_approvals_human(pending: &[ApprovalRequest], caps: &TerminalCapabilities) -> String {
    let strict_count = pending
        .iter()
        .filter(|r| is_strict_approval_request(r))
        .count();
    let title = if strict_count > 0 {
        format!("Approvals ({} pending, {strict_count} strict)", pending.len())
    } else {
        format!("Approvals ({} pending)", pending.len())
    };
    let mut out = format!(
        "{}\n{}\n",
        paint(&title, caps.color, |s| s.bold()),
        paint(&rule_line(caps.unicode, 48), caps.color, |s| s.dim())
    );
    if pending.is_empty() {
        out.push_str("No pending approvals.\n");
        return out;
    }
    for req in pending {
        let strict = is_strict_approval_request(req);
        let id = sanitize_terminal_text(&req.id);
        let tool = sanitize_terminal_text(&req.tool);
        let risk = sanitize_terminal_text(&req.risk);
        let tag = if strict { " [STRICT]" } else { "" };
        let masked_args = mask_tool_arguments(&req.args);
        let args_str = sanitize_terminal_text(&masked_args.to_string());
        let line = format!("  {id}  tool={tool}  risk={risk}{tag}");
        out.push_str(&paint(&line, caps.color, |s| {
            if strict {
                s.yellow().bold()
            } else {
                s
            }
        }));
        out.push('\n');
        out.push_str(&format!("    args: {args_str}\n"));
    }
    out
}

pub fn format_approval_decision_human(
    resp: &ApprovalDecisionResponse,
    caps: &TerminalCapabilities,
) -> String {
    format_kv_table(
        "Approval Decision",
        &[
            ("OK", resp.ok.to_string()),
            ("ID", sanitize_terminal_text(&resp.id)),
            ("Decision", sanitize_terminal_text(&resp.decision)),
        ],
        caps,
    )
}

pub fn format_artifacts_human(artifacts: &[Artifact], caps: &TerminalCapabilities) -> String {
    let title = format!("Artifacts ({})", artifacts.len());
    let mut out = format!(
        "{}\n{}\n",
        paint(&title, caps.color, |s| s.bold()),
        paint(&rule_line(caps.unicode, 48), caps.color, |s| s.dim())
    );
    if artifacts.is_empty() {
        out.push_str("No artifacts found.\n");
        return out;
    }
    for art in artifacts {
        let id = sanitize_terminal_text(&art.id);
        let kind = artifact_kind_label(&art.kind);
        let path = sanitize_terminal_text(&art.path);
        let sha_short: String = sanitize_terminal_text(&art.sha256)
            .chars()
            .take(12)
            .collect();
        out.push_str(&format!("  {id}  [{kind}]  sha256={sha_short}  {path}\n"));
    }
    out
}

pub fn format_artifact_preview_human(
    id: &str,
    preview: &ArtifactPreview,
    caps: &TerminalCapabilities,
) -> String {
    let safe_id = sanitize_terminal_text(id);
    let safe_text = sanitize_multiline_text(&preview.text);
    let mut out = format!(
        "{}\n{}\n",
        paint(&format!("Artifact Preview: {safe_id}"), caps.color, |s| s.bold()),
        paint(&rule_line(caps.unicode, 48), caps.color, |s| s.dim())
    );
    out.push_str(&safe_text);
    if !safe_text.ends_with('\n') {
        out.push('\n');
    }
    if preview.truncated {
        out.push_str(&paint("[truncated]\n", caps.color, |s| s.yellow()));
    }
    out
}

pub fn format_netmon_human(info: &NetmonInfo, caps: &TerminalCapabilities) -> String {
    let (label, detail) = format_net_status(&info.net_status);
    let status_val = match detail {
        Some(d) => format!("{label} ({d})"),
        None => label.to_owned(),
    };
    let status_styled = match info.net_status {
        NetStatus::Clean => paint(&status_val, caps.color, |s| s.green()),
        NetStatus::LanScoped(_) => paint(&status_val, caps.color, |s| s.yellow()),
        NetStatus::Violation(_) | NetStatus::MonitorError(_) => {
            paint(&status_val, caps.color, |s| s.red().bold())
        }
    };
    let mut out = format_kv_table(
        "Network Monitor",
        &[
            ("Root PID", info.root_pid.to_string()),
            ("Status", status_styled),
            ("Sockets", info.observations.len().to_string()),
        ],
        caps,
    );
    for obs in &info.observations {
        let proto = sanitize_terminal_text(&obs.protocol);
        let local = sanitize_terminal_text(&obs.local_addr);
        let remote = sanitize_terminal_text(&obs.remote_addr);
        out.push_str(&format!(
            "  pid={}  {proto}  {local} -> {remote}\n",
            obs.pid
        ));
    }
    out
}

pub fn format_sessions_list_human(
    sessions: &[ChatSessionSummary],
    total: usize,
    persisted: bool,
    caps: &TerminalCapabilities,
) -> String {
    let title = format!("Sessions ({}/{total}, persisted={persisted})", sessions.len());
    let mut out = format!(
        "{}\n{}\n",
        paint(&title, caps.color, |s| s.bold()),
        paint(&rule_line(caps.unicode, 52), caps.color, |s| s.dim())
    );
    if sessions.is_empty() {
        out.push_str("No chat sessions found.\n");
        return out;
    }
    for s in sessions {
        let id = sanitize_terminal_text(&s.id);
        let bot = sanitize_terminal_text(&s.bot_id);
        let stitle = sanitize_terminal_text(&s.title);
        let updated = sanitize_terminal_text(&s.updated_at);
        let mut flags = Vec::new();
        if s.pinned {
            flags.push("pinned");
        }
        if s.archived {
            flags.push("archived");
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(","))
        };
        out.push_str(&format!(
            "  {id}  [{bot}]  msgs={}  {stitle}{flag_str}  ({updated})\n",
            s.message_count
        ));
    }
    out
}

pub fn format_session_detail_human(detail: &ChatSessionDetail, caps: &TerminalCapabilities) -> String {
    let mut out = format_kv_table(
        "Session",
        &[
            ("ID", sanitize_terminal_text(&detail.id)),
            ("Title", sanitize_terminal_text(&detail.title)),
            ("Bot", sanitize_terminal_text(&detail.bot_id)),
            ("Owner", sanitize_terminal_text(&detail.owner_user_id)),
            ("Pinned", detail.pinned.to_string()),
            ("Archived", detail.archived.to_string()),
            ("Created", sanitize_terminal_text(&detail.created_at)),
            ("Updated", sanitize_terminal_text(&detail.updated_at)),
            ("Messages", detail.messages.len().to_string()),
        ],
        caps,
    );
    if !detail.messages.is_empty() {
        out.push('\n');
        for msg in &detail.messages {
            let sender = sanitize_terminal_text(&msg.sender);
            let bot = sanitize_terminal_text(&msg.bot_id);
            let ts = sanitize_terminal_text(&msg.created_at);
            let header = format!("[{sender}/{bot}] {ts}");
            out.push_str(&paint(&header, caps.color, |s| s.cyan()));
            out.push('\n');
            out.push_str(&sanitize_multiline_text(&msg.text));
            out.push('\n');
        }
    }
    out
}

pub fn format_prefs_human(path: &Path, prefs: &TerminalPrefs, caps: &TerminalCapabilities) -> String {
    let folders = if prefs.recent_code_folders.is_empty() {
        none_placeholder(caps.unicode).to_owned()
    } else {
        prefs
            .recent_code_folders
            .iter()
            .map(|f| sanitize_terminal_text(f))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format_kv_table(
        "Terminal Prefs",
        &[
            ("Path", sanitize_terminal_text(&path.display().to_string())),
            ("version", prefs.version.to_string()),
            ("theme", prefs.theme.as_str().to_owned()),
            ("density", density_label(prefs.density).to_owned()),
            ("motion", motion_label(prefs.motion).to_owned()),
            ("mouse", prefs.mouse.to_string()),
            ("reasoning", reasoning_label(prefs.display.reasoning).to_owned()),
            ("tool_activity", tool_activity_label(prefs.display.tool_activity).to_owned()),
            ("developer_mode", prefs.display.developer_mode.to_string()),
            ("last_bot", sanitize_terminal_text(&prefs.last_bot)),
            ("last_view", sanitize_terminal_text(&prefs.last_view)),
            ("recent_code_folders", folders),
        ],
        caps,
    )
}

pub fn format_bots_human(bots: &[BotPublic], caps: &TerminalCapabilities) -> String {
    let title = format!("Bots ({})", bots.len());
    let mut out = format!(
        "{}\n{}\n",
        paint(&title, caps.color, |s| s.bold()),
        paint(&rule_line(caps.unicode, 48), caps.color, |s| s.dim())
    );
    if bots.is_empty() {
        out.push_str("No bots configured.\n");
        return out;
    }
    for bot in bots {
        let id = sanitize_terminal_text(&bot.id);
        let name = sanitize_terminal_text(&bot.name);
        let desc = sanitize_terminal_text(&bot.description);
        let role = model_role_label(bot.model_role);
        out.push_str(&format!(
            "  {}  {name}  [{role}]  tools={}\n",
            paint(&id, caps.color, |s| s.cyan().bold()),
            bot.tools.len()
        ));
        if !desc.is_empty() {
            out.push_str(&format!("    {desc}\n"));
        }
    }
    out
}

// ============================================================================
// Live-checked approval decision core (testable without spawning a process)
// ============================================================================

/// Fetch live pending approvals, enforce fail-closed strict/`email_send` confirmation,
/// and submit the decision only when permitted.
pub async fn decide_approval_checked<F>(
    client: &DaemonClient,
    id: &str,
    allow: bool,
    stdin_tty: bool,
    read_confirm_line: F,
) -> ApprovalOutcome
where
    F: FnOnce(&ApprovalRequest) -> Option<String>,
{
    let pending = match client.fetch_approvals().await {
        Ok(list) => list,
        Err(err) => {
            return ApprovalOutcome::Error {
                code: err.code.clone(),
                message: err.message.clone(),
                status: (err.status != 0).then_some(err.status),
                exit: api_error_exit(&err),
            };
        }
    };

    let Some(req) = pending.into_iter().find(|r| r.id == id) else {
        return ApprovalOutcome::Error {
            code: "approval_not_found".to_owned(),
            message: format!("pending approval '{id}' not found on daemon"),
            status: Some(404),
            exit: CliExit::Failed,
        };
    };

    if allow && is_strict_approval_request(&req) {
        if !stdin_tty {
            return ApprovalOutcome::Denied {
                code: "strict_approval_requires_tty".to_owned(),
                message: format!(
                    "strict approval '{id}' (tool={}) refused without an interactive TTY; failing closed",
                    sanitize_terminal_text(&req.tool)
                ),
            };
        }
        let entered = read_confirm_line(&req);
        if entered.as_deref().map(str::trim) != Some("send") {
            return ApprovalOutcome::Denied {
                code: "approval_denied".to_owned(),
                message: format!(
                    "strict approval '{id}' was not confirmed with exact 'send'; denied"
                ),
            };
        }
    }

    let decision = ApprovalDecisionRequest {
        allow,
        edits: None,
        exclude_ops: Vec::new(),
    };
    match client.decide_approval(id, &decision).await {
        Ok(resp) => ApprovalOutcome::Decided(resp),
        Err(err) => ApprovalOutcome::Error {
            code: err.code.clone(),
            message: err.message.clone(),
            status: (err.status != 0).then_some(err.status),
            exit: api_error_exit(&err),
        },
    }
}

fn prompt_strict_approval_tty(req: &ApprovalRequest) -> Option<String> {
    let id = sanitize_terminal_text(&req.id);
    let tool = sanitize_terminal_text(&req.tool);
    let risk = sanitize_terminal_text(&req.risk);
    let args = sanitize_terminal_text(&mask_tool_arguments(&req.args).to_string());
    let mut stderr = io::stderr().lock();
    let _ = writeln!(
        stderr,
        "STRICT approval required: id={id} tool={tool} risk={risk}"
    );
    let _ = writeln!(stderr, "  args: {args}");
    let _ = write!(stderr, "Type exact 'send' to approve: ");
    let _ = stderr.flush();
    drop(stderr);

    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(n) if n > 0 => Some(line),
        _ => None,
    }
}

// ============================================================================
// Public CLI entrypoints
// ============================================================================

pub async fn run_models_cli(cfg: &SovereignConfig, args: ModelsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        ModelsAction::List => match client.fetch_models().await {
            Ok(info) => {
                if args.common.json {
                    emit_json_ok(&info)
                } else {
                    emit_human(&format_models_human(&info, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
        ModelsAction::Load { id } => {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "model id must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            match client.load_model(trimmed).await {
                Ok(resp) => {
                    if args.common.json {
                        emit_json_ok(&resp)
                    } else {
                        emit_human(&format_model_loaded_human(&resp, &caps))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
    }
}

pub async fn run_kb_cli(cfg: &SovereignConfig, args: KbCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        KbAction::Status => match client.fetch_kb_status().await {
            Ok(info) => {
                if args.common.json {
                    emit_json_ok(&info)
                } else {
                    emit_human(&format_kb_status_human(&info, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
        KbAction::Search {
            query,
            limit,
            scope,
        } => {
            let trimmed = query.trim();
            if trimmed.is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "search query must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            match client
                .search_kb(trimmed, limit.clamp(1, 100), scope.as_deref())
                .await
            {
                Ok(hits) => {
                    if args.common.json {
                        emit_json_ok(&json!({ "query": trimmed, "hits": hits }))
                    } else {
                        emit_human(&format_kb_search_human(trimmed, &hits, &caps))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
        KbAction::Ingest { path } => {
            let path_str = path.to_string_lossy().into_owned();
            if path_str.trim().is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "ingest path must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            match client.ingest_kb(&path_str).await {
                Ok(resp) => {
                    if args.common.json {
                        emit_json_ok(&resp)
                    } else {
                        emit_human(&format_kb_ingest_human(&resp, &caps))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
    }
}

pub async fn run_approvals_cli(cfg: &SovereignConfig, args: ApprovalsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        ApprovalsAction::List => match client.fetch_approvals().await {
            Ok(pending) => {
                let strict_count = pending
                    .iter()
                    .filter(|r| is_strict_approval_request(r))
                    .count();
                if args.common.json {
                    emit_json_ok(&json!({
                        "pending": pending,
                        "strict_count": strict_count,
                    }))
                } else {
                    emit_human(&format_approvals_human(&pending, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
        ApprovalsAction::Decide { id, allow, deny } => {
            if allow == deny {
                return emit_error(
                    args.common.json,
                    "invalid_usage",
                    "specify exactly one of --allow or --deny",
                    None,
                    CliExit::Usage,
                );
            }
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "approval id must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            match decide_approval_checked(
                &client,
                trimmed,
                allow,
                caps.stdin_tty,
                prompt_strict_approval_tty,
            )
            .await
            {
                ApprovalOutcome::Decided(resp) => {
                    if args.common.json {
                        emit_json_ok(&resp)
                    } else {
                        emit_human(&format_approval_decision_human(&resp, &caps))
                    }
                }
                ApprovalOutcome::Denied { code, message } => {
                    emit_error(args.common.json, code, message, None, CliExit::Partial)
                }
                ApprovalOutcome::Error {
                    code,
                    message,
                    status,
                    exit,
                } => emit_error(args.common.json, code, message, status, exit),
            }
        }
    }
}

pub async fn run_artifacts_cli(cfg: &SovereignConfig, args: ArtifactsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        ArtifactsAction::List => match client.fetch_artifacts().await {
            Ok(artifacts) => {
                if args.common.json {
                    emit_json_ok(&json!({ "artifacts": artifacts }))
                } else {
                    emit_human(&format_artifacts_human(&artifacts, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
        ArtifactsAction::Preview { id, max_chars } => {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "artifact id must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            match client.fetch_artifact_preview(trimmed, max_chars).await {
                Ok(preview) => {
                    if args.common.json {
                        emit_json_ok(&json!({
                            "id": trimmed,
                            "text": preview.text,
                            "truncated": preview.truncated,
                        }))
                    } else {
                        emit_human(&format_artifact_preview_human(trimmed, &preview, &caps))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
        ArtifactsAction::Download { id, out } => {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return emit_error(
                    args.common.json,
                    "invalid_input",
                    "artifact id must not be empty",
                    None,
                    CliExit::Usage,
                );
            }
            if out.as_os_str().is_empty() || out.is_dir() {
                return emit_error(
                    args.common.json,
                    "invalid_output_path",
                    format!("output path '{}' must be a file path", out.display()),
                    None,
                    CliExit::Usage,
                );
            }
            match client.download_artifact(trimmed).await {
                Ok(downloaded) => {
                    if let Err(err) = write_bytes_atomic(&out, &downloaded.bytes) {
                        return emit_error(
                            args.common.json,
                            "io_error",
                            format!("failed writing '{}': {err}", out.display()),
                            None,
                            CliExit::Failed,
                        );
                    }
                    if args.common.json {
                        emit_json_ok(&json!({
                            "id": trimmed,
                            "filename": downloaded.filename,
                            "out": out.display().to_string(),
                            "bytes": downloaded.bytes.len(),
                        }))
                    } else {
                        let out_s = sanitize_terminal_text(&out.display().to_string());
                        let fname = sanitize_terminal_text(&downloaded.filename);
                        let safe_id = sanitize_terminal_text(trimmed);
                        emit_human(&format_kv_table(
                            "Artifact Downloaded",
                            &[
                                ("ID", safe_id),
                                ("Filename", fname),
                                ("Output", out_s),
                                ("Bytes", downloaded.bytes.len().to_string()),
                            ],
                            &caps,
                        ))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
    }
}

pub async fn run_netmon_cli(cfg: &SovereignConfig, args: NetmonCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match client.fetch_netmon().await {
        Ok(info) => {
            let exit = match info.net_status {
                NetStatus::Violation(_) | NetStatus::MonitorError(_) => CliExit::Failed,
                NetStatus::Clean | NetStatus::LanScoped(_) => CliExit::Ok,
            };
            if args.common.json {
                emit_json_ok_with_exit(&info, exit)
            } else {
                let code = emit_human(&format_netmon_human(&info, &caps));
                if code == CliExit::Ok.to_exit_code() {
                    exit.to_exit_code()
                } else {
                    code
                }
            }
        }
        Err(err) => emit_api_error(args.common.json, &err),
    }
}

pub async fn run_sessions_cli(cfg: &SovereignConfig, args: SessionsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        SessionsAction::List { limit, q, archived } => {
            match client
                .list_chat_sessions(q.as_deref(), archived.as_deref())
                .await
            {
                Ok(resp) => {
                    let total = resp.sessions.len();
                    let cap = limit.max(1);
                    let truncated = total > cap;
                    let sessions: Vec<ChatSessionSummary> =
                        resp.sessions.into_iter().take(cap).collect();
                    if args.common.json {
                        emit_json_ok(&json!({
                            "sessions": sessions,
                            "persisted": resp.persisted,
                            "total": total,
                            "truncated": truncated,
                        }))
                    } else {
                        emit_human(&format_sessions_list_human(
                            &sessions,
                            total,
                            resp.persisted,
                            &caps,
                        ))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
        SessionsAction::Show { id } => match client.get_chat_session(id.trim()).await {
            Ok(detail) => {
                if args.common.json {
                    emit_json_ok(&detail)
                } else {
                    emit_human(&format_session_detail_human(&detail, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
        SessionsAction::Patch {
            id,
            title,
            pinned,
            archived,
        } => {
            if title.is_none() && pinned.is_none() && archived.is_none() {
                return emit_error(
                    args.common.json,
                    "invalid_usage",
                    "provide at least one of --title, --pinned, or --archived",
                    None,
                    CliExit::Usage,
                );
            }
            let patch = ChatSessionPatch {
                title,
                pinned,
                archived,
                truncate_to_count: None,
            };
            match client.patch_chat_session(id.trim(), &patch).await {
                Ok(detail) => {
                    if args.common.json {
                        emit_json_ok(&detail)
                    } else {
                        emit_human(&format_session_detail_human(&detail, &caps))
                    }
                }
                Err(err) => emit_api_error(args.common.json, &err),
            }
        }
        SessionsAction::Delete { id } => match client.delete_chat_session(id.trim()).await {
            Ok(resp) => {
                if args.common.json {
                    emit_json_ok(&resp)
                } else {
                    let DeleteResponse { deleted, id } = resp;
                    emit_human(&format_kv_table(
                        "Session Deleted",
                        &[
                            ("Deleted", deleted.to_string()),
                            ("ID", sanitize_terminal_text(&id)),
                        ],
                        &caps,
                    ))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
    }
}

pub async fn run_prefs_cli(cfg: &SovereignConfig, args: PrefsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let path = TerminalPrefs::path_for(&cfg.data_dir);
    match args.action {
        PrefsAction::Show => {
            let prefs = TerminalPrefs::load(&path);
            if args.common.json {
                emit_json_ok(&json!({
                    "path": path.display().to_string(),
                    "prefs": prefs,
                }))
            } else {
                emit_human(&format_prefs_human(&path, &prefs, &caps))
            }
        }
        PrefsAction::Set { key, value } => {
            match TerminalPrefs::update_field_atomic(&path, &key, &value) {
                Ok(prefs) => {
                    if args.common.json {
                        emit_json_ok(&json!({
                            "path": path.display().to_string(),
                            "key": key,
                            "prefs": prefs,
                        }))
                    } else {
                        emit_human(&format_prefs_human(&path, &prefs, &caps))
                    }
                }
                Err(err) => emit_error(
                    args.common.json,
                    "invalid_pref",
                    err,
                    None,
                    CliExit::Usage,
                ),
            }
        }
    }
}

pub async fn run_bots_cli(cfg: &SovereignConfig, args: BotsCliArgs) -> ExitCode {
    let caps = args.common.capabilities();
    let client = match build_client(cfg, &args.common) {
        Ok(c) => c,
        Err(err) => return emit_api_error(args.common.json, &err),
    };
    match args.action {
        BotsAction::List => match client.fetch_bots().await {
            Ok(bots) => {
                if args.common.json {
                    emit_json_ok(&json!({ "bots": bots }))
                } else {
                    emit_human(&format_bots_human(&bots, &caps))
                }
            }
            Err(err) => emit_api_error(args.common.json, &err),
        },
    }
}
