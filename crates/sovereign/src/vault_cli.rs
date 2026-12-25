//! Typed `sovereign vault` and `sovereign discovery` CLI commands.
//!
//! Both commands share the loopback-safe [`DaemonClient`] transport and the
//! connection/exit-code contract from `cli_output`. Successful `--json`
//! output is a single-line versioned envelope (`"v": 1`); human output is
//! aligned tables/trees with every daemon-supplied string sanitized and an
//! ASCII fallback when unicode is unavailable. There is intentionally NO
//! `vault export` subcommand (see `docs/cli-tui/PLAN.md` section 5).

use crate::cli_output::{
    sanitize_multiline_text, sanitize_terminal_text, CliExit, JsonErrorEnvelope,
    TerminalCapabilities, ENVELOPE_VERSION,
};
use crate::config::SovereignConfig;
use crate::daemon_client::vault::{
    CreateVaultSourceRequest, DeleteVaultSourceResponse, DiscoveryConfirmResponse,
    DiscoveryDraftResponse, DiscoveryStatusResponse, VaultBacklinkRow, VaultCalendarResponse,
    VaultDigestRunResponse, VaultGraphResponse, VaultNoteResponse, VaultSearchHit, VaultSourceRow,
    VaultTagRow, VaultTreeScope,
};
use crate::daemon_client::{connect_or_start, ApiError, ConnectionOptions, DaemonClient};
use crate::server::EmbeddedDaemon;
use clap::{Args, Subcommand};
use console::Style;
use serde_json::{json, Value};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_TABLE_COL_WIDTH: usize = 56;
const MAX_TREE_DEPTH: usize = 8;

// ---------------------------------------------------------------------------
// CLI argument types
// ---------------------------------------------------------------------------

/// CLI flags and subcommand for `sovereign vault`.
#[derive(Debug, Clone, Args)]
pub struct VaultCliArgs {
    /// Emit a single-line versioned JSON envelope (`"v": 1`) on stdout.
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
    /// Connect only; never auto-start an embedded daemon.
    #[arg(long = "connect-only", global = true)]
    pub connect_only: bool,
    /// Disable ANSI color in human output (also honors NO_COLOR).
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,
    /// Use ASCII-only glyphs in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: VaultCommand,
}

/// Subcommands for `sovereign vault`. There is deliberately no `export`.
#[derive(Debug, Clone, Subcommand)]
pub enum VaultCommand {
    /// List registered vault sources.
    Sources,
    /// Register a watched folder as a vault source.
    AddSource {
        /// Directory to watch (must exist).
        path: String,
        /// Optional source label.
        #[arg(long)]
        label: Option<String>,
    },
    /// Delete a vault source by id.
    DeleteSource {
        /// Source identifier (e.g. src_...).
        id: String,
    },
    /// Run the digest for today (one source scope, or all scopes).
    Digest {
        /// Optional source id; digests that source's scope.
        #[arg(long)]
        source: Option<String>,
    },
    /// Show the scoped note tree.
    Tree {
        /// Optional scope filter.
        #[arg(long)]
        scope: Option<String>,
    },
    /// Print one vault note (frontmatter, content, links, tags).
    Note {
        /// Note path within the vault.
        path: String,
    },
    /// List notes that link to a note.
    Backlinks {
        /// Note path within the vault.
        path: String,
    },
    /// List tags with note counts.
    Tags {
        /// Optional scope filter.
        #[arg(long)]
        scope: Option<String>,
    },
    /// Show the vault link graph (nodes and edges).
    Graph {
        /// Optional scope filter.
        #[arg(long)]
        scope: Option<String>,
    },
    /// Show the vault calendar for a month.
    Calendar {
        /// Month as YYYY-MM (defaults to the current month, UTC).
        #[arg(long)]
        month: Option<String>,
    },
    /// Search vault notes.
    Search {
        /// Search query.
        query: String,
        /// Optional scope filter.
        #[arg(long)]
        scope: Option<String>,
    },
}

/// CLI flags and subcommand for `sovereign discovery`.
#[derive(Debug, Clone, Args)]
pub struct DiscoveryCliArgs {
    /// Emit a single-line versioned JSON envelope (`"v": 1`) on stdout.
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
    /// Connect only; never auto-start an embedded daemon.
    #[arg(long = "connect-only", global = true)]
    pub connect_only: bool,
    /// Disable ANSI color in human output (also honors NO_COLOR).
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,
    /// Use ASCII-only glyphs in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: DiscoveryCommand,
}

/// Subcommands for `sovereign discovery`.
#[derive(Debug, Clone, Subcommand)]
pub enum DiscoveryCommand {
    /// Show discovery domain status.
    Status,
    /// Profile one source (or every visible source).
    Profile {
        /// Optional source id to profile.
        #[arg(long)]
        source: Option<String>,
    },
    /// Generate a discovery draft (optionally from one source).
    Draft {
        /// Optional source id to draft from.
        #[arg(long)]
        source: Option<String>,
    },
    /// Confirm a discovery draft read from a local JSON file.
    Confirm {
        /// Path to a JSON file containing the domain to confirm.
        #[arg(long)]
        file: PathBuf,
    },
    /// Show anomaly baselines (optionally for one source's scope).
    Baselines {
        /// Optional source id; filters baselines to that source's scope.
        #[arg(long)]
        source: Option<String>,
    },
}

// ---------------------------------------------------------------------------
// Fetch errors and results
// ---------------------------------------------------------------------------

/// Failure returned by a vault/discovery fetch: a daemon `ApiError` or a
/// local usage problem (bad month, unreadable confirm file, unknown source).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultCliError {
    Api(ApiError),
    Usage(String),
}

impl VaultCliError {
    pub fn code(&self) -> String {
        match self {
            Self::Api(err) => err.code.clone(),
            Self::Usage(_) => "usage".to_owned(),
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Api(err) => err.message.clone(),
            Self::Usage(message) => message.clone(),
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api(err) if err.status != 0 => Some(err.status),
            _ => None,
        }
    }

    /// Map to the canonical CLI exit codes: unreachable daemon and local
    /// usage problems exit 2; auth and server failures exit 1.
    pub fn exit_code(&self) -> CliExit {
        match self {
            Self::Usage(_) => CliExit::Usage,
            Self::Api(err) => {
                if err.status == 0 {
                    CliExit::Usage
                } else if err.is_unauthorized() || err.is_forbidden() {
                    CliExit::Failed
                } else if matches!(err.status, 400..=499) {
                    CliExit::Usage
                } else {
                    CliExit::Failed
                }
            }
        }
    }
}

impl fmt::Display for VaultCliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(err) => write!(f, "{err}"),
            Self::Usage(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for VaultCliError {}

impl From<ApiError> for VaultCliError {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

/// Typed result of a [`VaultCommand`] fetch.
#[derive(Debug, Clone, PartialEq)]
pub enum VaultFetchResult {
    Sources(Vec<VaultSourceRow>),
    Source(VaultSourceRow),
    Deleted(DeleteVaultSourceResponse),
    Digest(VaultDigestRunResponse),
    Tree(Vec<VaultTreeScope>),
    Note(Box<VaultNoteResponse>),
    Backlinks(Vec<VaultBacklinkRow>),
    Tags(Vec<VaultTagRow>),
    Graph(Box<VaultGraphResponse>),
    Calendar(Box<VaultCalendarResponse>),
    Search(Vec<VaultSearchHit>),
}

/// Typed result of a [`DiscoveryCommand`] fetch.
#[derive(Debug, Clone, PartialEq)]
pub enum DiscoveryFetchResult {
    Status(DiscoveryStatusResponse),
    Profiles(Vec<Value>),
    Draft(DiscoveryDraftResponse),
    Confirmed(DiscoveryConfirmResponse),
    Baselines(Value),
}

// ---------------------------------------------------------------------------
// Small pure helpers (slug, dates, month validation)
// ---------------------------------------------------------------------------

fn slugify_scope(raw: &str) -> String {
    let mut out = String::new();
    let mut last_was_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_was_dash = false;
        } else if !out.is_empty() && !last_was_dash {
            out.push('-');
            last_was_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    let trimmed: String = out.chars().take(48).collect();
    let trimmed = trimmed.trim_end_matches('-');
    if trimmed.is_empty() {
        "operations".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Derive the vault scope for a new source from its directory path: the
/// slugified final path component, falling back to `operations`.
pub fn source_scope_for_path(path: &str) -> String {
    let raw = Path::new(path.trim())
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    slugify_scope(&raw)
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm (public domain formula).
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Format a UTC calendar date (`YYYY-MM-DD`) from days since 1970-01-01.
pub fn utc_ymd_from_unix_days(days_since_epoch: i64) -> String {
    let (year, month, day) = civil_from_days(days_since_epoch);
    format!("{year:04}-{month:02}-{day:02}")
}

fn today_unix_days() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| (elapsed.as_secs() / 86_400) as i64)
        .unwrap_or(0)
}

/// Validate a `YYYY-MM` calendar month string.
pub fn validate_calendar_month(raw: &str) -> Result<(), VaultCliError> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split('-').collect();
    let valid = parts.len() == 2
        && parts[0].len() == 4
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1].len() == 2
        && parts[1].bytes().all(|b| b.is_ascii_digit())
        && parts[0].parse::<u32>().is_ok_and(|year| year <= 9999)
        && parts[1].parse::<u32>().is_ok_and(|month| (1..=12).contains(&month));
    if valid {
        Ok(())
    } else {
        Err(VaultCliError::Usage(format!(
            "invalid month '{raw}': expected YYYY-MM with month 01..=12"
        )))
    }
}

fn current_year_month() -> String {
    let (year, month, _) = civil_from_days(today_unix_days());
    format!("{year:04}-{month:02}")
}

async fn resolve_source_scope(client: &DaemonClient, source_id: &str) -> Result<String, VaultCliError> {
    let id = source_id.trim();
    if id.is_empty() {
        return Err(VaultCliError::Usage("source id must not be empty".to_owned()));
    }
    let sources = client.list_vault_sources().await?;
    sources
        .into_iter()
        .find(|row| row.source_id == id)
        .map(|row| row.scope)
        .ok_or_else(|| VaultCliError::Usage(format!("unknown source '{id}'")))
}

// ---------------------------------------------------------------------------
// Fetch layer
// ---------------------------------------------------------------------------

/// Execute a vault subcommand against the daemon and return its typed result.
pub async fn fetch_vault_result(
    client: &DaemonClient,
    command: &VaultCommand,
) -> Result<VaultFetchResult, VaultCliError> {
    match command {
        VaultCommand::Sources => Ok(VaultFetchResult::Sources(client.list_vault_sources().await?)),
        VaultCommand::AddSource { path, label } => {
            let location = path.trim().to_owned();
            if location.is_empty() {
                return Err(VaultCliError::Usage("source path must not be empty".to_owned()));
            }
            let labels = label
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| vec![value.to_owned()])
                .unwrap_or_default();
            let request = CreateVaultSourceRequest {
                kind: "watched_folder".to_owned(),
                scope: source_scope_for_path(&location),
                location,
                labels,
                clearance: None,
                retention_days: None,
            };
            Ok(VaultFetchResult::Source(client.create_vault_source(&request).await?))
        }
        VaultCommand::DeleteSource { id } => Ok(VaultFetchResult::Deleted(
            client.delete_vault_source(id.trim()).await?,
        )),
        VaultCommand::Digest { source } => {
            let scope = match source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => Some(resolve_source_scope(client, id).await?),
                None => None,
            };
            let date = utc_ymd_from_unix_days(today_unix_days());
            Ok(VaultFetchResult::Digest(
                client.run_vault_digest(&date, scope.as_deref()).await?,
            ))
        }
        VaultCommand::Tree { scope } => Ok(VaultFetchResult::Tree(
            client.get_vault_tree(scope.as_deref()).await?,
        )),
        VaultCommand::Note { path } => Ok(VaultFetchResult::Note(Box::new(
            client.get_vault_note(path.trim()).await?,
        ))),
        VaultCommand::Backlinks { path } => Ok(VaultFetchResult::Backlinks(
            client.get_vault_backlinks(path.trim()).await?,
        )),
        VaultCommand::Tags { scope } => Ok(VaultFetchResult::Tags(
            client.get_vault_tags(scope.as_deref()).await?,
        )),
        VaultCommand::Graph { scope } => Ok(VaultFetchResult::Graph(Box::new(
            client.get_vault_graph(scope.as_deref()).await?,
        ))),
        VaultCommand::Calendar { month } => {
            let month = month
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(current_year_month);
            validate_calendar_month(&month)?;
            Ok(VaultFetchResult::Calendar(Box::new(
                client.get_vault_calendar(&month, None).await?,
            )))
        }
        VaultCommand::Search { query, scope } => {
            if query.trim().is_empty() {
                return Err(VaultCliError::Usage("search query must not be empty".to_owned()));
            }
            Ok(VaultFetchResult::Search(
                client.search_vault(query.trim(), scope.as_deref(), DEFAULT_SEARCH_LIMIT).await?,
            ))
        }
    }
}

/// Execute a discovery subcommand against the daemon and return its typed result.
pub async fn fetch_discovery_result(
    client: &DaemonClient,
    command: &DiscoveryCommand,
) -> Result<DiscoveryFetchResult, VaultCliError> {
    match command {
        DiscoveryCommand::Status => Ok(DiscoveryFetchResult::Status(client.discovery_status().await?)),
        DiscoveryCommand::Profile { source } => Ok(DiscoveryFetchResult::Profiles(
            client.run_discovery_profile(source.as_deref()).await?,
        )),
        DiscoveryCommand::Draft { source } => {
            let ids: Option<Vec<String>> = source
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|id| vec![id.to_owned()]);
            Ok(DiscoveryFetchResult::Draft(
                client.run_discovery_draft(ids.as_deref()).await?,
            ))
        }
        DiscoveryCommand::Confirm { file } => {
            let raw = std::fs::read_to_string(file).map_err(|err| {
                VaultCliError::Usage(format!("cannot read confirm file '{}': {err}", file.display()))
            })?;
            let domain: Value = serde_json::from_str(&raw).map_err(|err| {
                VaultCliError::Usage(format!(
                    "confirm file '{}' is not valid JSON: {err}",
                    file.display()
                ))
            })?;
            Ok(DiscoveryFetchResult::Confirmed(
                client.confirm_discovery(&domain).await?,
            ))
        }
        DiscoveryCommand::Baselines { source } => {
            let scope = match source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => Some(resolve_source_scope(client, id).await?),
                None => None,
            };
            Ok(DiscoveryFetchResult::Baselines(
                client.discovery_baselines(scope.as_deref(), None, None).await?,
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// JSON envelopes
// ---------------------------------------------------------------------------

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_else(|_| json!({}))
}

fn with_version(mut value: Value) -> Value {
    match value.as_object_mut() {
        Some(map) => {
            map.insert("v".to_owned(), json!(ENVELOPE_VERSION));
            value
        }
        None => json!({ "v": ENVELOPE_VERSION, "value": value }),
    }
}

/// Build the versioned (`"v": 1`) JSON envelope for a vault result.
pub fn vault_result_json(result: &VaultFetchResult) -> Value {
    match result {
        VaultFetchResult::Sources(rows) => json!({ "v": ENVELOPE_VERSION, "sources": to_value(rows) }),
        VaultFetchResult::Source(row) => json!({ "v": ENVELOPE_VERSION, "source": to_value(row) }),
        VaultFetchResult::Deleted(deleted) => {
            json!({ "v": ENVELOPE_VERSION, "deleted": deleted.deleted, "source_id": deleted.source_id })
        }
        VaultFetchResult::Digest(digest) => {
            json!({ "v": ENVELOPE_VERSION, "digests_written": digest.digests_written, "notes": digest.notes })
        }
        VaultFetchResult::Tree(scopes) => json!({ "v": ENVELOPE_VERSION, "scopes": to_value(scopes) }),
        VaultFetchResult::Note(note) => json!({ "v": ENVELOPE_VERSION, "note": to_value(note.as_ref()) }),
        VaultFetchResult::Backlinks(rows) => {
            json!({ "v": ENVELOPE_VERSION, "backlinks": to_value(rows) })
        }
        VaultFetchResult::Tags(rows) => json!({ "v": ENVELOPE_VERSION, "tags": to_value(rows) }),
        VaultFetchResult::Graph(graph) => {
            json!({ "v": ENVELOPE_VERSION, "nodes": graph.nodes, "edges": graph.edges })
        }
        VaultFetchResult::Calendar(calendar) => {
            json!({ "v": ENVELOPE_VERSION, "month": calendar.month, "days": calendar.days })
        }
        VaultFetchResult::Search(rows) => json!({ "v": ENVELOPE_VERSION, "hits": to_value(rows) }),
    }
}

/// Build the versioned (`"v": 1`) JSON envelope for a discovery result.
pub fn discovery_result_json(result: &DiscoveryFetchResult) -> Value {
    match result {
        DiscoveryFetchResult::Status(status) => with_version(to_value(status)),
        DiscoveryFetchResult::Profiles(profiles) => {
            json!({ "v": ENVELOPE_VERSION, "profiles": profiles })
        }
        DiscoveryFetchResult::Draft(draft) => with_version(to_value(draft)),
        DiscoveryFetchResult::Confirmed(confirmed) => with_version(to_value(confirmed)),
        DiscoveryFetchResult::Baselines(value) => with_version(value.clone()),
    }
}

// ---------------------------------------------------------------------------
// Human formatting
// ---------------------------------------------------------------------------

fn clean(raw: &str) -> String {
    sanitize_terminal_text(raw)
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

fn none_mark(caps: &TerminalCapabilities) -> &'static str {
    if caps.unicode { "\u{2014}" } else { "-" }
}

fn rule_char(caps: &TerminalCapabilities) -> char {
    if caps.unicode { '\u{2500}' } else { '-' }
}

fn header_line(title: &str, caps: &TerminalCapabilities) -> String {
    let width = UnicodeWidthStr::width(title).clamp(44, 80);
    let rule: String = std::iter::repeat_n(rule_char(caps), width).collect();
    format!(
        "{}\n{}\n",
        paint(title, caps.color, |s| s.bold()),
        paint(&rule, caps.color, |s| s.dim())
    )
}

fn kv_block(rows: &[(&str, String)], caps: &TerminalCapabilities) -> String {
    let label_width = rows
        .iter()
        .map(|(label, _)| UnicodeWidthStr::width(*label))
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (label, value) in rows {
        let pad = label_width.saturating_sub(UnicodeWidthStr::width(*label));
        let padded = format!("{}{}", label, " ".repeat(pad));
        out.push_str(&paint(&padded, caps.color, |s| s.dim()));
        out.push_str("  ");
        out.push_str(&clean(value));
        out.push('\n');
    }
    out
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width + 2 > max_width {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push_str("..");
    out
}

fn aligned_table(headers: &[&str], rows: &[Vec<String>], caps: &TerminalCapabilities) -> String {
    let cleaned: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| truncate_to_width(&clean(cell), MAX_TABLE_COL_WIDTH))
                .collect()
        })
        .collect();
    let col_count = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| UnicodeWidthStr::width(*h)).collect();
    for row in &cleaned {
        for (index, cell) in row.iter().enumerate().take(col_count) {
            widths[index] = widths[index].max(UnicodeWidthStr::width(cell.as_str()));
        }
    }
    let render_row = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .take(col_count)
            .map(|(index, cell)| {
                let pad = widths[index].saturating_sub(UnicodeWidthStr::width(cell.as_str()));
                format!("{}{}", cell, " ".repeat(pad))
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let header_cells: Vec<String> = headers.iter().map(|h| (*h).to_owned()).collect();
    let header = render_row(&header_cells);
    let total_width: usize = widths.iter().sum::<usize>() + 2 * col_count.saturating_sub(1);
    let rule: String = std::iter::repeat_n(rule_char(caps), total_width.min(120)).collect();
    let mut out = String::new();
    out.push_str(&paint(&header, caps.color, |s| s.dim().bold()));
    out.push('\n');
    out.push_str(&paint(&rule, caps.color, |s| s.dim()));
    out.push('\n');
    for row in &cleaned {
        out.push_str(&render_row(row));
        out.push('\n');
    }
    out
}

fn scalar_text(value: &Value, caps: &TerminalCapabilities) -> String {
    match value {
        Value::String(text) => clean(text),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => none_mark(caps).to_owned(),
        Value::Array(_) | Value::Object(_) => compact_value(value),
    }
}

fn compact_value(value: &Value) -> String {
    let text = match value {
        Value::String(text) => clean(text),
        _ => clean(&value.to_string()),
    };
    let clipped: String = text.chars().take(80).collect();
    if text.chars().count() > 80 {
        format!("{clipped}...")
    } else {
        clipped
    }
}

fn push_value_lines(
    value: &Value,
    indent: usize,
    depth: usize,
    caps: &TerminalCapabilities,
    lines: &mut Vec<String>,
) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                lines.push(format!("{pad}{{}}"));
                return;
            }
            if depth > MAX_TREE_DEPTH {
                lines.push(format!("{pad}..."));
                return;
            }
            for (key, child) in map {
                let label = clean(key);
                match child {
                    Value::Object(child_map) if !child_map.is_empty() => {
                        lines.push(format!("{pad}{label}:"));
                        push_value_lines(child, indent + 2, depth + 1, caps, lines);
                    }
                    Value::Array(child_arr) if !child_arr.is_empty() => {
                        lines.push(format!("{pad}{label}:"));
                        push_value_lines(child, indent + 2, depth + 1, caps, lines);
                    }
                    _ => lines.push(format!("{pad}{label}: {}", scalar_text(child, caps))),
                }
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                lines.push(format!("{pad}[]"));
                return;
            }
            if depth > MAX_TREE_DEPTH {
                lines.push(format!("{pad}..."));
                return;
            }
            for item in items {
                match item {
                    Value::Object(map) if !map.is_empty() => {
                        lines.push(format!("{pad}-"));
                        push_value_lines(item, indent + 2, depth + 1, caps, lines);
                    }
                    Value::Array(arr) if !arr.is_empty() => {
                        lines.push(format!("{pad}-"));
                        push_value_lines(item, indent + 2, depth + 1, caps, lines);
                    }
                    _ => lines.push(format!("{pad}- {}", scalar_text(item, caps))),
                }
            }
        }
        _ => lines.push(format!("{pad}{}", scalar_text(value, caps))),
    }
}

fn value_tree(value: &Value, caps: &TerminalCapabilities) -> String {
    let mut lines = Vec::new();
    push_value_lines(value, 0, 0, caps, &mut lines);
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn field_text(value: &Value, keys: &[&str]) -> Option<String> {
    let object = value.as_object()?;
    for key in keys {
        if let Some(child) = object.get(*key) {
            match child {
                Value::String(text) => return Some(clean(text)),
                Value::Number(number) => return Some(number.to_string()),
                Value::Bool(flag) => return Some(flag.to_string()),
                _ => continue,
            }
        }
    }
    None
}

fn joined_values(values: &[String], caps: &TerminalCapabilities) -> String {
    if values.is_empty() {
        none_mark(caps).to_owned()
    } else {
        values.iter().map(|v| clean(v)).collect::<Vec<_>>().join(", ")
    }
}

fn source_rows(row: &VaultSourceRow, caps: &TerminalCapabilities) -> Vec<(&'static str, String)> {
    vec![
        ("Kind", clean(&row.kind)),
        ("Scope", clean(&row.scope)),
        ("Location", clean(&row.location)),
        ("Labels", joined_values(&row.labels, caps)),
        ("Clearance", clean(&row.clearance)),
        ("Retention", format!("{}d", row.retention_days)),
        ("Enabled", if row.enabled { "yes" } else { "no" }.to_owned()),
        (
            "Last polled",
            row.last_polled_at
                .as_deref()
                .map(clean)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| none_mark(caps).to_owned()),
        ),
    ]
}

fn format_source_block(row: &VaultSourceRow, caps: &TerminalCapabilities) -> String {
    let mut out = paint(&clean(&row.source_id), caps.color, |s| s.bold());
    out.push('\n');
    out.push_str(&kv_block(&source_rows(row, caps), caps));
    out
}

fn format_note_human(note: &VaultNoteResponse, caps: &TerminalCapabilities) -> String {
    let mut rows: Vec<(&str, String)> = vec![
        ("Path", clean(&note.path)),
        ("Scope", clean(&note.scope)),
    ];
    if let Some(title) = note.title.as_deref().filter(|value| !value.trim().is_empty()) {
        rows.push(("Title", clean(title)));
    }
    if let Some(kind) = note.kind.as_deref().filter(|value| !value.trim().is_empty()) {
        rows.push(("Kind", clean(kind)));
    }
    if let Some(date) = note.date.as_deref().filter(|value| !value.trim().is_empty()) {
        rows.push(("Date", clean(date)));
    }
    if let Some(count) = note.anomaly_count {
        rows.push(("Anomalies", count.to_string()));
    }
    if !note.sha256.is_empty() {
        let short: String = clean(&note.sha256).chars().take(16).collect();
        rows.push(("SHA256", short));
    }
    rows.push(("Links", joined_values(&note.links, caps)));
    rows.push(("Tags", joined_values(&note.tags, caps)));

    let mut out = header_line(&format!("Vault Note {}", clean(&note.path)), caps);
    out.push_str(&kv_block(&rows, caps));
    if let Value::Object(map) = &note.frontmatter {
        if !map.is_empty() {
            out.push_str("Frontmatter:\n");
            out.push_str(&value_tree(&note.frontmatter, caps));
        }
    } else if !matches!(note.frontmatter, Value::Null) {
        out.push_str("Frontmatter:\n");
        out.push_str(&value_tree(&note.frontmatter, caps));
    }
    let content = sanitize_multiline_text(&note.content_md);
    if !content.trim().is_empty() {
        out.push_str("Content:\n");
        out.push_str(&content);
        if !content.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Render a vault result as aligned human text with sanitization and an
/// ASCII fallback when `!caps.unicode`; zero ANSI escapes when `!caps.color`.
pub fn format_vault_human(result: &VaultFetchResult, caps: &TerminalCapabilities) -> String {
    match result {
        VaultFetchResult::Sources(rows) => {
            if rows.is_empty() {
                let mut out = header_line("Vault Sources (0)", caps);
                out.push_str("No vault sources.\n");
                out.push_str("Add one with: sovereign vault add-source <path>\n");
                return out;
            }
            let mut out = header_line(&format!("Vault Sources ({})", rows.len()), caps);
            for (index, row) in rows.iter().enumerate() {
                if index > 0 {
                    let rule: String = std::iter::repeat_n(rule_char(caps), 44).collect();
                    out.push_str(&paint(&rule, caps.color, |s| s.dim()));
                    out.push('\n');
                }
                out.push_str(&format_source_block(row, caps));
            }
            out
        }
        VaultFetchResult::Source(row) => {
            let mut out = header_line("Vault Source Added", caps);
            out.push_str(&format_source_block(row, caps));
            out
        }
        VaultFetchResult::Deleted(deleted) => {
            let mut out = header_line("Vault Source Deleted", caps);
            out.push_str(&kv_block(
                &[
                    ("Deleted", if deleted.deleted { "yes" } else { "no" }.to_owned()),
                    ("Source", clean(&deleted.source_id)),
                ],
                caps,
            ));
            out
        }
        VaultFetchResult::Digest(digest) => {
            let mut out = header_line("Vault Digest", caps);
            out.push_str(&kv_block(
                &[("Digests written", digest.digests_written.to_string())],
                caps,
            ));
            for note in &digest.notes {
                out.push_str(&format!("- {}\n", clean(note)));
            }
            out
        }
        VaultFetchResult::Tree(scopes) => {
            if scopes.is_empty() {
                let mut out = header_line("Vault Tree", caps);
                out.push_str("No vault scopes.\n");
                return out;
            }
            let mut out = header_line("Vault Tree", caps);
            for scope in scopes {
                out.push_str(&paint(&clean(&scope.scope), caps.color, |s| s.bold()));
                out.push('\n');
                if scope.nodes.is_empty() {
                    out.push_str(&format!("  {}\n", none_mark(caps)));
                } else {
                    for node in &scope.nodes {
                        let mut lines = Vec::new();
                        push_value_lines(node, 2, 0, caps, &mut lines);
                        out.push_str(&lines.join("\n"));
                        out.push('\n');
                    }
                }
            }
            out
        }
        VaultFetchResult::Note(note) => format_note_human(note, caps),
        VaultFetchResult::Backlinks(rows) => {
            if rows.is_empty() {
                let mut out = header_line("Vault Backlinks (0)", caps);
                out.push_str("No backlinks.\n");
                return out;
            }
            let mut out = header_line(&format!("Vault Backlinks ({})", rows.len()), caps);
            let table_rows: Vec<Vec<String>> = rows
                .iter()
                .map(|row| {
                    vec![
                        clean(&row.source_path),
                        if row.title.trim().is_empty() {
                            none_mark(caps).to_owned()
                        } else {
                            clean(&row.title)
                        },
                        clean(&row.snippet),
                    ]
                })
                .collect();
            out.push_str(&aligned_table(&["Path", "Title", "Snippet"], &table_rows, caps));
            out
        }
        VaultFetchResult::Tags(rows) => {
            if rows.is_empty() {
                let mut out = header_line("Vault Tags (0)", caps);
                out.push_str("No tags.\n");
                return out;
            }
            let mut out = header_line(&format!("Vault Tags ({})", rows.len()), caps);
            let table_rows: Vec<Vec<String>> = rows
                .iter()
                .map(|row| {
                    vec![
                        clean(&row.tag),
                        row.count.to_string(),
                        joined_values(&row.notes, caps),
                    ]
                })
                .collect();
            out.push_str(&aligned_table(&["Tag", "Notes", "Note paths"], &table_rows, caps));
            out
        }
        VaultFetchResult::Graph(graph) => {
            let mut out = header_line("Vault Graph", caps);
            out.push_str(&kv_block(
                &[
                    ("Nodes", graph.nodes.len().to_string()),
                    ("Edges", graph.edges.len().to_string()),
                ],
                caps,
            ));
            if !graph.nodes.is_empty() {
                out.push_str("Nodes:\n");
                for node in &graph.nodes {
                    let label = field_text(node, &["id", "label", "title", "name"])
                        .unwrap_or_else(|| compact_value(node));
                    out.push_str(&format!("- {label}\n"));
                }
            }
            if !graph.edges.is_empty() {
                out.push_str("Edges:\n");
                for edge in &graph.edges {
                    let from = field_text(edge, &["source", "from", "from_id"]);
                    let to = field_text(edge, &["target", "to", "to_id"]);
                    let line = match (from, to) {
                        (Some(from), Some(to)) => format!("{from} -> {to}"),
                        _ => compact_value(edge),
                    };
                    out.push_str(&format!("- {line}\n"));
                }
            }
            out
        }
        VaultFetchResult::Calendar(calendar) => {
            let mut out = header_line(&format!("Vault Calendar {}", clean(&calendar.month)), caps);
            if calendar.days.is_empty() {
                out.push_str("No calendar entries.\n");
            }
            for day in &calendar.days {
                let parts: Vec<String> = ["date", "day", "count", "entries", "notes", "title", "path", "kind"]
                    .iter()
                    .filter_map(|key| field_text(day, &[*key]))
                    .collect();
                let line = if parts.is_empty() {
                    compact_value(day)
                } else {
                    parts.join(" | ")
                };
                out.push_str(&format!("- {line}\n"));
            }
            out
        }
        VaultFetchResult::Search(rows) => {
            if rows.is_empty() {
                let mut out = header_line("Vault Search (0)", caps);
                out.push_str("No matching notes.\n");
                return out;
            }
            let mut out = header_line(&format!("Vault Search ({})", rows.len()), caps);
            let table_rows: Vec<Vec<String>> = rows
                .iter()
                .map(|row| {
                    vec![
                        format!("{:.2}", row.score),
                        clean(&row.scope),
                        clean(&row.path),
                        clean(&row.snippet),
                    ]
                })
                .collect();
            out.push_str(&aligned_table(&["Score", "Scope", "Path", "Snippet"], &table_rows, caps));
            out
        }
    }
}

/// Render a discovery result as aligned human text with sanitization and an
/// ASCII fallback when `!caps.unicode`.
pub fn format_discovery_human(result: &DiscoveryFetchResult, caps: &TerminalCapabilities) -> String {
    match result {
        DiscoveryFetchResult::Status(status) => {
            let mut out = header_line("Discovery Status", caps);
            out.push_str(&kv_block(
                &[
                    ("Has domain", if status.has_domain { "yes" } else { "no" }.to_owned()),
                    ("Confirmed", if status.confirmed { "yes" } else { "no" }.to_owned()),
                    ("Sources profiled", status.sources_profiled.to_string()),
                ],
                caps,
            ));
            if let Some(domain) = status.domain.as_ref().filter(|value| !value.is_null()) {
                out.push_str("Domain:\n");
                out.push_str(&value_tree(domain, caps));
            }
            out
        }
        DiscoveryFetchResult::Profiles(profiles) => {
            if profiles.is_empty() {
                let mut out = header_line("Discovery Profiles (0)", caps);
                out.push_str("No discovery profiles.\n");
                return out;
            }
            let mut out = header_line(&format!("Discovery Profiles ({})", profiles.len()), caps);
            for (index, profile) in profiles.iter().enumerate() {
                if index > 0 {
                    let rule: String = std::iter::repeat_n(rule_char(caps), 44).collect();
                    out.push_str(&paint(&rule, caps.color, |s| s.dim()));
                    out.push('\n');
                }
                out.push_str(&value_tree(profile, caps));
            }
            out
        }
        DiscoveryFetchResult::Draft(draft) => {
            let mut out = header_line("Discovery Draft", caps);
            for warning in &draft.validation_warnings {
                out.push_str(&format!("warning: {}\n", clean(warning)));
            }
            out.push_str("Draft:\n");
            out.push_str(&value_tree(&draft.draft, caps));
            out
        }
        DiscoveryFetchResult::Confirmed(confirmed) => {
            let mut out = header_line("Discovery Confirmed", caps);
            out.push_str(&kv_block(
                &[
                    ("Confirmed", if confirmed.confirmed { "yes" } else { "no" }.to_owned()),
                    ("Confirmed at", clean(&confirmed.confirmed_at)),
                    ("Coworkers", joined_values(&confirmed.coworkers_provisioned, caps)),
                ],
                caps,
            ));
            out
        }
        DiscoveryFetchResult::Baselines(value) => {
            let mut out = header_line("Discovery Baselines", caps);
            let is_empty = match value {
                Value::Object(map) => map.is_empty(),
                Value::Array(items) => items.is_empty(),
                Value::Null => true,
                _ => false,
            };
            if is_empty {
                out.push_str("No baselines.\n");
            } else {
                out.push_str(&value_tree(value, caps));
            }
            out
        }
    }
}

// ---------------------------------------------------------------------------
// Entrypoints
// ---------------------------------------------------------------------------

fn caps_for(json: bool, no_color: bool, ascii: bool) -> TerminalCapabilities {
    let mut caps = TerminalCapabilities::detect();
    if json || no_color {
        caps.color = false;
    }
    if ascii {
        caps.unicode = false;
    }
    caps
}

fn write_stdout_text(text: &str) -> CliExit {
    let mut stdout = io::stdout().lock();
    let result = if text.ends_with('\n') {
        write!(stdout, "{text}")
    } else {
        writeln!(stdout, "{text}")
    };
    match result.and_then(|()| stdout.flush()) {
        Ok(()) => CliExit::Ok,
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => CliExit::Ok,
        Err(err) => {
            let _ = writeln!(io::stderr(), "output error: {}", clean(&err.to_string()));
            CliExit::Failed
        }
    }
}

fn emit_error(err: &VaultCliError, json: bool) -> ExitCode {
    if json {
        let envelope = JsonErrorEnvelope::new(err.code(), err.message(), err.status());
        let line = envelope
            .to_json_line()
            .unwrap_or_else(|_| "{\"v\":1,\"ok\":false,\"error\":{\"code\":\"error\",\"message\":\"internal output error\"}}".to_owned());
        let _ = writeln!(io::stdout(), "{line}");
    } else {
        let _ = writeln!(
            io::stderr(),
            "Error ({}): {}",
            clean(&err.code()),
            clean(&err.message())
        );
    }
    err.exit_code().to_exit_code()
}

fn emit_result<T>(
    result: Result<T, VaultCliError>,
    json: bool,
    caps: &TerminalCapabilities,
    json_fn: impl FnOnce(&T) -> Value,
    human_fn: impl FnOnce(&T, &TerminalCapabilities) -> String,
) -> ExitCode {
    match result {
        Ok(value) => {
            if json {
                let line = serde_json::to_string(&json_fn(&value))
                    .unwrap_or_else(|_| "{\"v\":1}".to_owned());
                write_stdout_text(&line).to_exit_code()
            } else {
                write_stdout_text(&human_fn(&value, caps)).to_exit_code()
            }
        }
        Err(err) => emit_error(&err, json),
    }
}

async fn connect_client(
    cfg: &SovereignConfig,
    url: Option<&str>,
    token: Option<&str>,
    port: Option<u16>,
    connect_only: bool,
    json: bool,
) -> Result<(DaemonClient, Option<EmbeddedDaemon>), ExitCode> {
    let opts = ConnectionOptions {
        url: url.map(str::to_owned),
        token: token.map(str::to_owned),
        port,
        connect_only,
    };
    match connect_or_start(cfg, &opts).await {
        Ok(connected) => Ok((connected.client, connected.embedded)),
        Err(err) => Err(emit_error(&VaultCliError::Usage(err.to_string()), json)),
    }
}

/// Entrypoint for `sovereign vault`.
pub async fn run_vault_cli(cfg: &SovereignConfig, args: VaultCliArgs) -> ExitCode {
    let caps = caps_for(args.json, args.no_color, args.ascii);
    // Snapshot connection inputs before `args.command` is borrowed by fetch.
    let (json, url, token, port, connect_only) = (
        args.json,
        args.url.clone(),
        args.token.clone(),
        args.port,
        args.connect_only,
    );
    let (client, mut embedded) = match connect_client(
        cfg,
        url.as_deref(),
        token.as_deref(),
        port,
        connect_only,
        json,
    )
    .await
    {
        Ok(pair) => pair,
        Err(exit) => return exit,
    };
    let result = fetch_vault_result(&client, &args.command).await;
    drop(client);
    if let Some(daemon) = embedded.take() {
        daemon.shutdown().await;
    }
    emit_result(result, json, &caps, vault_result_json, format_vault_human)
}

/// Entrypoint for `sovereign discovery`.
pub async fn run_discovery_cli(cfg: &SovereignConfig, args: DiscoveryCliArgs) -> ExitCode {
    let caps = caps_for(args.json, args.no_color, args.ascii);
    let (json, url, token, port, connect_only) = (
        args.json,
        args.url.clone(),
        args.token.clone(),
        args.port,
        args.connect_only,
    );
    let (client, mut embedded) = match connect_client(
        cfg,
        url.as_deref(),
        token.as_deref(),
        port,
        connect_only,
        json,
    )
    .await
    {
        Ok(pair) => pair,
        Err(exit) => return exit,
    };
    let result = fetch_discovery_result(&client, &args.command).await;
    drop(client);
    if let Some(daemon) = embedded.take() {
        daemon.shutdown().await;
    }
    emit_result(result, json, &caps, discovery_result_json, format_discovery_human)
}
