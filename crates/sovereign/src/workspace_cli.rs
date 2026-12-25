//! Typed workspace CLI commands (`routines`, `inbox`, `mail`, `contacts`,
//! and `memory`) over the shared daemon client.
//!
//! These commands follow `status_cli`: they never auto-start an embedded
//! daemon, emit a versioned JSON envelope with `--json`, sanitize daemon
//! strings in human mode, and map outcomes onto the canonical exit codes
//! (`0` ok, `1` failed, `2` usage/unreachable, `3` fail-closed partial).

use crate::cli_output::{
    sanitize_multiline_text, sanitize_terminal_text, CliExit, JsonErrorEnvelope,
    TerminalCapabilities, ENVELOPE_VERSION,
};
use crate::config::SovereignConfig;
use crate::daemon_client::ring::{
    CreateContactRequest, CreateRoutineRequest, InboxResolveRequest, PatchContactRequest,
    PatchRoutineRequest,
};
use crate::daemon_client::{resolve_bearer_token, ApiError, DaemonClient};
use clap::{Args, Subcommand};
use console::Style;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// CLI flags for `sovereign routines`.
#[derive(Debug, Clone, Args)]
pub struct RoutinesCliArgs {
    /// Emit a versioned JSON envelope on stdout; errors stay on stderr.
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
    /// Connect only (accepted for CLI symmetry; these commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI colour in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use ASCII-only punctuation in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: RoutinesCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum RoutinesCommand {
    /// List routines, optionally filtered by bot.
    List {
        /// Only list routines for this bot.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Create a routine from a JSON request file.
    Create {
        /// Path to a JSON file containing a create-routine request object.
        #[arg(long)]
        file: PathBuf,
    },
    /// Patch a routine from a JSON request file.
    Patch {
        /// Routine identifier.
        id: String,
        /// Path to a JSON file containing a patch-routine request object.
        #[arg(long)]
        file: PathBuf,
    },
    /// Delete a routine.
    Delete {
        /// Routine identifier.
        id: String,
    },
    /// Run a routine now.
    Run {
        /// Routine identifier.
        id: String,
    },
    /// List recent runs of a routine.
    Runs {
        /// Routine identifier.
        id: String,
        /// Maximum number of runs to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

/// CLI flags for `sovereign inbox`.
#[derive(Debug, Clone, Args)]
pub struct InboxCliArgs {
    /// Emit a versioned JSON envelope on stdout; errors stay on stderr.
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
    /// Connect only (accepted for CLI symmetry; these commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI colour in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use ASCII-only punctuation in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: InboxCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum InboxCommand {
    /// List inbox items.
    List {
        /// Inbox tab filter (server-defined, e.g. needs_you, fyi, done).
        #[arg(long)]
        tab: Option<String>,
        /// Maximum number of items to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Resolve an inbox item.
    Resolve {
        /// Inbox item identifier.
        id: String,
        /// Approve this item once (never approve-always).
        #[arg(long, required_unless_present = "deny", conflicts_with = "deny")]
        allow: bool,
        /// Deny this item.
        #[arg(long)]
        deny: bool,
    },
    /// Fetch the daily brief for a date.
    BriefGet {
        /// Brief date, YYYY-MM-DD (defaults to today on the daemon).
        #[arg(long)]
        date: Option<String>,
    },
    /// Save edited brief sections from a JSON file.
    BriefSave {
        /// Brief date, YYYY-MM-DD.
        date: String,
        /// Path to a JSON file containing a sections object.
        #[arg(long)]
        file: PathBuf,
    },
}

/// CLI flags for `sovereign mail`.
#[derive(Debug, Clone, Args)]
pub struct MailCliArgs {
    /// Emit a versioned JSON envelope on stdout; errors stay on stderr.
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
    /// Connect only (accepted for CLI symmetry; these commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI colour in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use ASCII-only punctuation in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: MailCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum MailCommand {
    /// List mail messages in the inbox folder.
    List {
        /// Maximum number of messages to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one mail message with its body.
    Show {
        /// Mail message identifier.
        id: String,
    },
    /// Mark one mail message as read.
    Read {
        /// Mail message identifier.
        id: String,
    },
    /// List mail accounts visible to the caller.
    Accounts,
    /// List mail peers.
    Peers,
    /// Test the mail connection configured on the daemon.
    Test,
}

/// CLI flags for `sovereign contacts`.
#[derive(Debug, Clone, Args)]
pub struct ContactsCliArgs {
    /// Emit a versioned JSON envelope on stdout; errors stay on stderr.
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
    /// Connect only (accepted for CLI symmetry; these commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI colour in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use ASCII-only punctuation in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: ContactsCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ContactsCommand {
    /// List contacts, optionally filtered by a search query.
    List {
        /// Search query matched against contact fields.
        #[arg(long)]
        q: Option<String>,
    },
    /// Add a contact from a JSON request file.
    Add {
        /// Path to a JSON file containing a create-contact request object.
        #[arg(long)]
        file: PathBuf,
    },
    /// Patch a contact from a JSON request file.
    Patch {
        /// Contact identifier.
        id: i64,
        /// Path to a JSON file containing a patch-contact request object.
        #[arg(long)]
        file: PathBuf,
    },
    /// Delete a contact.
    Delete {
        /// Contact identifier.
        id: i64,
    },
}

/// CLI flags for `sovereign memory`.
#[derive(Debug, Clone, Args)]
pub struct MemoryCliArgs {
    /// Emit a versioned JSON envelope on stdout; errors stay on stderr.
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
    /// Connect only (accepted for CLI symmetry; these commands never auto-start a daemon).
    #[arg(long, global = true)]
    pub connect_only: bool,
    /// Disable ANSI colour in human output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use ASCII-only punctuation in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
    #[command(subcommand)]
    pub command: MemoryCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum MemoryCommand {
    /// List memory items for the caller.
    List,
    /// List recent memory journal entries.
    Journal {
        /// Maximum number of journal entries to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Undo one memory journal entry.
    Undo {
        /// Memory journal entry identifier.
        journal_id: String,
    },
}

// ---------------------------------------------------------------------------
// Shared plumbing
// ---------------------------------------------------------------------------

fn effective_caps(base: TerminalCapabilities, no_color: bool, ascii: bool) -> TerminalCapabilities {
    let mut caps = base;
    if no_color {
        caps.color = false;
    }
    if ascii {
        caps.unicode = false;
    }
    caps
}

/// Terminal capabilities after applying `--no-color` / `--ascii` overrides.
pub fn workspace_terminal_capabilities(no_color: bool, ascii: bool) -> TerminalCapabilities {
    effective_caps(TerminalCapabilities::detect(), no_color, ascii)
}

fn resolve_base_url(cfg: &SovereignConfig, url: Option<&str>, port: Option<u16>) -> String {
    if let Some(explicit) = url {
        let trimmed = explicit.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let port = port.unwrap_or(cfg.port);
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

fn make_client(
    cfg: &SovereignConfig,
    url: Option<&str>,
    token: Option<&str>,
    port: Option<u16>,
) -> Result<DaemonClient, WorkspaceCliError> {
    let base_url = resolve_base_url(cfg, url, port);
    let token = resolve_bearer_token(cfg, token);
    DaemonClient::new(base_url, token).map_err(WorkspaceCliError::from)
}

/// Error type carrying the canonical CLI exit mapping for workspace commands.
#[derive(Debug)]
pub enum WorkspaceCliError {
    Api(ApiError),
    Usage {
        code: String,
        message: String,
    },
    /// Fail-closed refusal (for example a strict inbox approval attempted
    /// without an interactive confirmation). Mapped to exit code 3 and no
    /// resolve/approve request is posted for the refused action.
    Partial {
        message: String,
    },
}

impl WorkspaceCliError {
    pub fn usage(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Usage {
            code: code.into(),
            message: message.into(),
        }
    }

    fn parts(&self) -> (String, String, Option<u16>, CliExit) {
        match self {
            Self::Api(err) => (
                err.code.clone(),
                err.message.clone(),
                (err.status != 0).then_some(err.status),
                api_error_exit(err),
            ),
            Self::Usage { code, message } => (code.clone(), message.clone(), None, CliExit::Usage),
            Self::Partial { message } => (
                "strict_confirmation_required".to_owned(),
                message.clone(),
                Some(3),
                CliExit::Partial,
            ),
        }
    }

    pub fn exit_code(&self) -> CliExit {
        self.parts().3
    }
}

impl From<ApiError> for WorkspaceCliError {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

fn api_error_exit(err: &ApiError) -> CliExit {
    if err.code == "connection" || err.is_unauthorized() || err.is_ring_disabled() {
        CliExit::Usage
    } else {
        CliExit::Failed
    }
}

struct CommandOutput {
    json: Value,
    human: String,
}

fn versioned_json_value(data: Value) -> Value {
    match data {
        Value::Object(mut object) => {
            object.insert("v".to_owned(), json!(ENVELOPE_VERSION));
            Value::Object(object)
        }
        other => json!({ "v": ENVELOPE_VERSION, "data": other }),
    }
}

fn print_success(output: CommandOutput, json_mode: bool) -> ExitCode {
    let mut stdout = io::stdout().lock();
    let write_result = if json_mode {
        match serde_json::to_string(&versioned_json_value(output.json)) {
            Ok(line) => writeln!(stdout, "{line}"),
            Err(err) => {
                let envelope = JsonErrorEnvelope::new("output_error", err.to_string(), None);
                if let Ok(line) = envelope.to_json_line() {
                    let _ = writeln!(io::stderr(), "{line}");
                }
                return CliExit::Failed.to_exit_code();
            }
        }
    } else {
        let result = stdout.write_all(output.human.as_bytes());
        match result {
            Ok(()) if !output.human.ends_with('\n') => writeln!(stdout),
            other => other,
        }
    };
    match write_result.and_then(|()| stdout.flush()) {
        Ok(()) => CliExit::Ok.to_exit_code(),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => CliExit::Ok.to_exit_code(),
        Err(err) => {
            if json_mode {
                let envelope = JsonErrorEnvelope::new("output_error", err.to_string(), None);
                if let Ok(line) = envelope.to_json_line() {
                    let _ = writeln!(io::stderr(), "{line}");
                }
            } else {
                let _ = writeln!(
                    io::stderr(),
                    "error: output_error: {}",
                    sanitize_terminal_text(&err.to_string())
                );
            }
            CliExit::Failed.to_exit_code()
        }
    }
}

fn print_error(error: &WorkspaceCliError, json_mode: bool) -> ExitCode {
    let exit = error.exit_code();
    if json_mode {
        let envelope = match error {
            WorkspaceCliError::Api(err) => err.to_json_envelope(),
            WorkspaceCliError::Usage { code, message } => {
                JsonErrorEnvelope::new(code.clone(), message.clone(), None)
            }
            WorkspaceCliError::Partial { message } => {
                JsonErrorEnvelope::new("strict_confirmation_required", message.clone(), Some(3))
            }
        };
        if let Ok(line) = envelope.to_json_line() {
            let _ = writeln!(io::stderr(), "{line}");
        }
    } else {
        let (code, message, _status, _exit) = error.parts();
        let _ = writeln!(
            io::stderr(),
            "error: {}: {}",
            sanitize_terminal_text(&code),
            sanitize_terminal_text(&message)
        );
    }
    exit.to_exit_code()
}

fn read_json_file<T: DeserializeOwned>(path: &Path) -> Result<T, WorkspaceCliError> {
    let text = fs::read_to_string(path).map_err(|err| {
        WorkspaceCliError::usage(
            "read_file_failed",
            format!("failed to read {}: {err}", path.display()),
        )
    })?;
    serde_json::from_str::<T>(&text).map_err(|err| {
        WorkspaceCliError::usage(
            "invalid_json",
            format!("invalid JSON in {}: {err}", path.display()),
        )
    })
}

// ---------------------------------------------------------------------------
// Sanitizing human rendering helpers
// ---------------------------------------------------------------------------

fn clean_text(raw: &str) -> String {
    sanitize_terminal_text(raw)
}

fn clean_lines(raw: &str) -> String {
    sanitize_multiline_text(raw)
}

fn paint(text: &str, caps: &TerminalCapabilities, style_fn: impl FnOnce(Style) -> Style) -> String {
    if caps.color {
        style_fn(Style::new().force_styling(true))
            .apply_to(text)
            .to_string()
    } else {
        text.to_owned()
    }
}

fn heading(text: &str, caps: &TerminalCapabilities) -> String {
    paint(text, caps, |style| style.bold())
}

fn separator(caps: &TerminalCapabilities) -> &'static str {
    if caps.unicode {
        " \u{00B7} "
    } else {
        " | "
    }
}

fn none_mark(caps: &TerminalCapabilities) -> &'static str {
    if caps.unicode {
        "\u{2014}"
    } else {
        "-"
    }
}

fn field_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn display_field(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(raw) = field_str(value, key) {
            let cleaned = clean_text(raw);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    String::new()
}

fn display_field_opt(value: &Value, keys: &[&str]) -> Option<String> {
    let text = display_field(value, keys);
    (!text.is_empty()).then_some(text)
}

fn scalar_display(value: &Value) -> String {
    match value {
        Value::String(raw) => clean_text(raw),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(num) => num.to_string(),
        Value::Null => String::new(),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(scalar_display)
                .filter(|s| !s.is_empty())
                .collect();
            parts.join(", ")
        }
        Value::Object(_) => clean_lines(&serde_json::to_string_pretty(value).unwrap_or_default()),
    }
}

fn field_display(value: &Value, key: &str) -> String {
    value.get(key).map(scalar_display).unwrap_or_default()
}

fn field_multiline(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(raw)) => clean_lines(raw),
        Some(other) => scalar_display(other),
        None => String::new(),
    }
}

fn bool_field(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn join_nonempty(parts: &[String], sep: &str) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(sep)
}

fn append_detail(lines: &mut Vec<String>, label: &str, text: String) {
    if !text.is_empty() {
        lines.push(format!("  {label} {text}"));
    }
}

fn append_labeled_multiline(lines: &mut Vec<String>, label: &str, text: String) {
    if !text.trim().is_empty() {
        let indented = text.replace('\n', "\n  ");
        lines.push(format!("  {label}: {indented}"));
    }
}

fn extract_array(value: &Value, keys: &[&str]) -> Vec<Value> {
    if let Some(items) = value.as_array() {
        return items.clone();
    }
    if let Some(object) = value.as_object() {
        for key in keys {
            if let Some(items) = object.get(*key).and_then(Value::as_array) {
                return items.clone();
            }
        }
    }
    Vec::new()
}

fn format_object_lines(value: &Value, caps: &TerminalCapabilities, indent: &str) -> Vec<String> {
    let Some(object) = value.as_object() else {
        let text = scalar_display(value);
        return (!text.is_empty())
            .then_some(format!("{indent}{text}"))
            .into_iter()
            .collect();
    };
    const PRIORITY: &[&str] = &[
        "id",
        "item_id",
        "routine_id",
        "journal_id",
        "status",
        "state",
        "title",
        "name",
        "summary",
        "subject",
        "email",
        "bot_id",
        "folder",
        "tab",
        "source",
        "created_at",
        "sent_at",
        "updated_at",
        "run_id",
        "card_status",
        "error",
        "message",
        "ok",
        "deleted",
        "enabled",
        "unread",
    ];
    let mut keys: Vec<String> = object.keys().cloned().collect();
    keys.sort_by(|left, right| {
        let rank = |key: &str| {
            PRIORITY
                .iter()
                .position(|candidate| *candidate == key)
                .unwrap_or(usize::MAX)
        };
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });

    let mut lines = Vec::new();
    for key in keys {
        if key == "v" {
            continue;
        }
        let Some(raw) = object.get(&key) else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let rendered = match raw {
            Value::String(inner) => clean_lines(inner),
            _ => scalar_display(raw),
        };
        if rendered.trim().is_empty() {
            continue;
        }
        let indented = rendered.replace('\n', &format!("\n{indent}  "));
        lines.push(format!("{indent}{}: {}", clean_text(&key), indented));
    }
    if lines.is_empty() {
        lines.push(format!("{indent}{}", none_mark(caps)));
    }
    lines
}

fn unwrap_single(value: &Value) -> &Value {
    if let Some(object) = value.as_object() {
        for key in [
            "routine", "item", "message", "contact", "account", "peer", "result", "data",
        ] {
            if let Some(nested) = object.get(key) {
                if nested.is_object() || nested.is_array() {
                    return nested;
                }
            }
        }
    }
    value
}

/// Generic sanitized human rendering for object results that do not have a
/// dedicated formatter (mutations, test probes, and brief payloads).
pub fn format_value_human(title: &str, value: &Value, caps: &TerminalCapabilities) -> String {
    let mut lines = vec![heading(&clean_text(title), caps)];
    let target = unwrap_single(value);
    match target {
        Value::Object(_) => {
            lines.extend(format_object_lines(target, caps, ""));
        }
        Value::Array(items) => {
            for item in items {
                if item.is_object() {
                    lines.extend(format_object_lines(item, caps, ""));
                } else {
                    let text = scalar_display(item);
                    if !text.is_empty() {
                        lines.push(text);
                    }
                }
            }
            if lines.len() == 1 {
                lines.push(none_mark(caps).to_owned());
            }
        }
        _ => {
            let text = scalar_display(target);
            lines.push(if text.is_empty() {
                none_mark(caps).to_owned()
            } else {
                text
            });
        }
    }
    if let Some(status) = display_field_opt(value, &["card_status"]) {
        lines.push(format!("card_status: {status}"));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Routines rendering
// ---------------------------------------------------------------------------

/// Render routine rows as sanitized human lines.
pub fn format_routines_human(routines: &[Value], caps: &TerminalCapabilities) -> String {
    if routines.is_empty() {
        return "No routines.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Routines", caps)];
    for routine in routines {
        let id = display_field(routine, &["id", "routine_id"]);
        let bot = display_field(routine, &["bot_id", "bot"]);
        let title = display_field(routine, &["title_sentence", "title", "name"]);
        let state = match bool_field(routine, "enabled") {
            Some(true) => "enabled".to_owned(),
            Some(false) => "disabled".to_owned(),
            None => display_field(routine, &["status", "state"]),
        };
        let first = join_nonempty(&[id, bot, state, title], sep);
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        let mut details = Vec::new();
        for (label, keys) in [
            ("schedule", &["schedule"][..]),
            ("trigger", &["trigger_kind", "trigger"][..]),
            ("recipe", &["recipe_id", "recipe"][..]),
            ("next", &["next_run_at"][..]),
            ("last status", &["last_status"][..]),
            ("last run", &["last_run_at"][..]),
        ] {
            let text = display_field(routine, keys);
            if !text.is_empty() {
                details.push(format!("{label} {text}"));
            }
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
    }
    lines.join("\n")
}

/// Render routine-run rows as sanitized human lines.
pub fn format_routine_runs_human(runs: &[Value], caps: &TerminalCapabilities) -> String {
    if runs.is_empty() {
        return "No routine runs.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Routine runs", caps)];
    for run in runs {
        let first = join_nonempty(
            &[
                display_field(run, &["id"]),
                display_field(run, &["status", "state"]),
                display_field(run, &["triggered_at", "created_at"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        append_detail(&mut lines, "run:", display_field(run, &["run_id"]));
        append_labeled_multiline(&mut lines, "summary", field_multiline(run, "summary"));
        append_labeled_multiline(&mut lines, "error", field_multiline(run, "error"));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Inbox rendering and strict gating
// ---------------------------------------------------------------------------

fn inbox_item_id(item: &Value) -> String {
    display_field(item, &["item_id", "id"])
}

/// True when an inbox item describes a strict action: a strict tier, the
/// email-send tool, or an email preview anywhere in the item payload. The
/// server-generated card summary is also treated as a signal, because the
/// inbox row does not expose the card payload tier/tool directly.
pub fn inbox_item_is_strict(item: &Value) -> bool {
    fn visit(value: &Value, in_preview: bool) -> bool {
        match value {
            Value::Object(object) => {
                for (key, child) in object {
                    if key == "tier"
                        && child
                            .as_str()
                            .is_some_and(|text| text.trim().eq_ignore_ascii_case("strict"))
                    {
                        return true;
                    }
                    if key == "tool"
                        && child
                            .as_str()
                            .is_some_and(|text| text.trim() == "email_send")
                    {
                        return true;
                    }
                    if in_preview
                        && key == "kind"
                        && child.as_str().is_some_and(|text| text.trim() == "email")
                    {
                        return true;
                    }
                    if visit(child, in_preview || key == "preview") {
                        return true;
                    }
                }
                false
            }
            Value::Array(items) => items.iter().any(|child| visit(child, in_preview)),
            _ => false,
        }
    }

    if visit(item, false) {
        return true;
    }
    for key in ["title", "summary", "source"] {
        if field_str(item, key).is_some_and(|text| text.contains("email_send")) {
            return true;
        }
    }
    false
}

/// True only for the exact confirmation word `send` (surrounding whitespace
/// from the terminal line is ignored).
pub fn confirmation_is_send(input: &str) -> bool {
    input.trim() == "send"
}

/// Gate decision for approving (`--allow`) an inbox item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxAllowDecision {
    /// Post `approve_once` without typing a confirmation.
    Allowed,
    /// An interactive terminal must type the exact word `send` first.
    RequireSend,
    /// No interactive terminal for a strict/unknown item: refuse, post nothing.
    DenyNoTty,
}

/// Decide whether approving an inbox item may proceed.
///
/// Items detected as strict (or items that cannot be found and therefore
/// cannot be proven non-strict) require a TTY `send` confirmation. Denying
/// an item never goes through this gate because denial is the safe action.
pub fn inbox_allow_decision(stdin_tty: bool, item: Option<&Value>) -> InboxAllowDecision {
    match item {
        Some(value) if !inbox_item_is_strict(value) => InboxAllowDecision::Allowed,
        _ => {
            if stdin_tty {
                InboxAllowDecision::RequireSend
            } else {
                InboxAllowDecision::DenyNoTty
            }
        }
    }
}

fn inbox_item_lines(item: &Value, caps: &TerminalCapabilities) -> Vec<String> {
    let sep = separator(caps);
    let tab = display_field(item, &["tab"]);
    let mut first_parts = vec![inbox_item_id(item)];
    if !tab.is_empty() {
        first_parts.push(format!("[{tab}]"));
    }
    first_parts.push(display_field(item, &["title", "name"]));
    if inbox_item_is_strict(item) {
        first_parts.push("[strict]".to_owned());
    }
    let first = join_nonempty(&first_parts, sep);
    let mut lines = vec![if first.is_empty() {
        none_mark(caps).to_owned()
    } else {
        first
    }];
    append_labeled_multiline(&mut lines, "summary", field_multiline(item, "summary"));
    let mut details = Vec::new();
    for (label, keys) in [
        ("source", &["source"][..]),
        ("created", &["created_at"][..]),
        ("thread", &["thread_id"][..]),
        ("run", &["run_id"][..]),
        ("routine", &["routine_id"][..]),
    ] {
        let text = display_field(item, keys);
        if !text.is_empty() {
            details.push(format!("{label} {text}"));
        }
    }
    if !details.is_empty() {
        lines.push(format!("  {}", details.join(sep)));
    }
    lines
}

/// Render an inbox list payload (`{"items": [...], "counts": {...}}` or an
/// array) as sanitized human lines.
pub fn format_inbox_human(value: &Value, caps: &TerminalCapabilities) -> String {
    let sep = separator(caps);
    let mut lines = Vec::new();
    if let Some(counts) = value.get("counts") {
        let mut parts = Vec::new();
        for key in ["needs_you", "fyi", "done"] {
            let text = field_display(counts, key);
            if !text.is_empty() {
                parts.push(format!("{key} {text}"));
            }
        }
        if parts.is_empty() {
            lines.push(heading("Inbox", caps));
        } else {
            lines.push(heading(&format!("Inbox ({})", parts.join(sep)), caps));
        }
    } else {
        lines.push(heading("Inbox", caps));
    }

    let items = extract_array(value, &["items"]);
    if items.is_empty() {
        lines.push("No inbox items.".to_owned());
        return lines.join("\n");
    }
    for item in &items {
        lines.extend(inbox_item_lines(item, caps));
    }
    lines.join("\n")
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// True when `date` is a real calendar date in `YYYY-MM-DD` form.
pub fn is_valid_brief_date(date: &str) -> bool {
    let trimmed = date.trim();
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 3 {
        return false;
    }
    if parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return false;
    }
    if !parts
        .iter()
        .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return false;
    }
    let Ok(year) = parts[0].parse::<i64>() else {
        return false;
    };
    let Ok(month) = parts[1].parse::<u32>() else {
        return false;
    };
    let Ok(day) = parts[2].parse::<u32>() else {
        return false;
    };
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

fn validate_brief_date(date: &str) -> Result<String, WorkspaceCliError> {
    let trimmed = date.trim();
    if is_valid_brief_date(trimmed) {
        Ok(trimmed.to_owned())
    } else {
        Err(WorkspaceCliError::usage(
            "invalid_date",
            format!("date must be YYYY-MM-DD: {}", clean_text(date)),
        ))
    }
}

/// Render a daily-brief payload as sanitized human lines.
pub fn format_inbox_brief_human(value: &Value, caps: &TerminalCapabilities) -> String {
    let date = display_field(value, &["date"]);
    let title = if date.is_empty() {
        "Inbox brief".to_owned()
    } else {
        format!("Inbox brief {date}")
    };
    let mut lines = vec![heading(&title, caps)];

    if let Some(sections) = value.get("sections").and_then(Value::as_object) {
        if sections.is_empty() {
            lines.push(none_mark(caps).to_owned());
            return lines.join("\n");
        }
        for (name, section) in sections {
            lines.push(heading(&clean_text(name), caps));
            match section {
                Value::String(raw) => {
                    let text = clean_lines(raw);
                    if !text.is_empty() {
                        lines.push(format!("  {}", text.replace('\n', "\n  ")));
                    }
                }
                Value::Array(items) => {
                    if items.is_empty() {
                        lines.push(format!("  {}", none_mark(caps)));
                    }
                    for item in items {
                        if item.is_object() {
                            lines.extend(format_object_lines(item, caps, "  "));
                        } else {
                            let text = scalar_display(item);
                            if !text.is_empty() {
                                lines.push(format!("  - {text}"));
                            }
                        }
                    }
                }
                Value::Object(_) => {
                    lines.extend(format_object_lines(section, caps, "  "));
                }
                _ => {
                    let text = scalar_display(section);
                    if !text.is_empty() {
                        lines.push(format!("  {text}"));
                    }
                }
            }
        }
        return lines.join("\n");
    }

    lines.extend(format_object_lines(value, caps, ""));
    lines.join("\n")
}

/// Resolve one inbox item, applying the strict confirmation gate for
/// approvals. This is the testable core behind `run_inbox_cli`:
/// `confirm_send` is invoked only when a TTY `send` confirmation is required.
pub async fn execute_inbox_resolve(
    client: &DaemonClient,
    item_id: &str,
    allow: bool,
    stdin_tty: bool,
    confirm_send: impl FnOnce() -> String,
) -> Result<Value, WorkspaceCliError> {
    let cleaned_id = clean_text(item_id);
    if !allow {
        let request = InboxResolveRequest {
            action: "deny".to_owned(),
            answer: None,
            edits: None,
        };
        return client
            .resolve_inbox_item(item_id, &request)
            .await
            .map_err(WorkspaceCliError::from);
    }

    let list = client.list_inbox(None, 100).await?;
    let items = extract_array(&list, &["items"]);
    let item = items
        .iter()
        .find(|candidate| inbox_item_id(candidate) == cleaned_id);
    match inbox_allow_decision(stdin_tty, item) {
        InboxAllowDecision::Allowed => {}
        InboxAllowDecision::DenyNoTty => {
            return Err(WorkspaceCliError::Partial {
                message: format!(
                    "denied: strict/email_send inbox item {cleaned_id} requires an interactive terminal"
                ),
            });
        }
        InboxAllowDecision::RequireSend => {
            let _ = write!(io::stderr(), "type \"send\" to approve {cleaned_id} > ");
            let _ = io::stderr().flush();
            if !confirmation_is_send(&confirm_send()) {
                return Err(WorkspaceCliError::Partial {
                    message: format!(
                        "denied: confirmation did not match for inbox item {cleaned_id}"
                    ),
                });
            }
        }
    }

    let request = InboxResolveRequest {
        action: "approve_once".to_owned(),
        answer: None,
        edits: None,
    };
    client
        .resolve_inbox_item(item_id, &request)
        .await
        .map_err(WorkspaceCliError::from)
}

// ---------------------------------------------------------------------------
// Mail rendering
// ---------------------------------------------------------------------------

fn address_list(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::Array(items)) => {
            let parts: Vec<String> = items
                .iter()
                .map(scalar_display)
                .filter(|text| !text.is_empty())
                .collect();
            parts.join(", ")
        }
        Some(Value::String(raw)) => clean_text(raw),
        Some(other) => scalar_display(other),
        None => String::new(),
    }
}

/// Render a mail list payload (`{"messages": [...], ...}`) as sanitized lines.
pub fn format_mail_messages_human(value: &Value, caps: &TerminalCapabilities) -> String {
    let sep = separator(caps);
    let mut lines = Vec::new();
    let reader = display_field(value, &["reader"]);
    if reader.is_empty() {
        lines.push(heading("Mail", caps));
    } else {
        lines.push(heading(&format!("Mail ({reader})"), caps));
    }

    let messages = extract_array(value, &["messages", "items"]);
    if messages.is_empty() {
        lines.push("No mail messages.".to_owned());
        return lines.join("\n");
    }
    for message in &messages {
        let mut first_parts = Vec::new();
        let unread = bool_field(message, "unread");
        let is_read = bool_field(message, "is_read").map(|read| !read);
        if unread == Some(true) || is_read == Some(false) {
            first_parts.push("[unread]".to_owned());
        }
        first_parts.push(display_field(message, &["id"]));
        first_parts.push(display_field(message, &["from_address", "from"]));
        first_parts.push(display_field(message, &["subject", "title"]));
        let first = join_nonempty(&first_parts, sep);
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });

        let mut details = Vec::new();
        for (label, keys) in [
            ("folder", &["folder"][..]),
            ("source", &["source"][..]),
            ("date", &["sent_at", "created_at", "date"][..]),
        ] {
            let text = display_field(message, keys);
            if !text.is_empty() {
                details.push(format!("{label} {text}"));
            }
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
        append_labeled_multiline(&mut lines, "snippet", field_multiline(message, "snippet"));
    }
    lines.join("\n")
}

/// Render one mail message detail payload as sanitized human lines.
pub fn format_mail_message_human(value: &Value, caps: &TerminalCapabilities) -> String {
    let message = value.get("message").unwrap_or(value);
    let subject = display_field(message, &["subject", "title"]);
    let mut lines = vec![heading(
        if subject.is_empty() {
            "Mail message"
        } else {
            &subject
        },
        caps,
    )];
    append_detail(&mut lines, "id:", display_field(message, &["id"]));
    append_detail(
        &mut lines,
        "from:",
        display_field(message, &["from_address", "from"]),
    );
    append_detail(&mut lines, "to:", address_list(message, "to_addresses"));
    if address_list(message, "to_addresses").is_empty() {
        append_detail(&mut lines, "to:", address_list(message, "to"));
    }
    let cc = address_list(message, "cc_addresses");
    let cc = if cc.is_empty() {
        address_list(message, "cc")
    } else {
        cc
    };
    append_detail(&mut lines, "cc:", cc);
    append_detail(
        &mut lines,
        "date:",
        display_field(message, &["sent_at", "created_at", "date"]),
    );
    append_detail(&mut lines, "folder:", display_field(message, &["folder"]));
    append_detail(&mut lines, "source:", display_field(message, &["source"]));

    let body = field_multiline(message, "body_text");
    let body = if body.is_empty() {
        field_multiline(message, "body")
    } else {
        body
    };
    if !body.is_empty() {
        lines.push(String::new());
        lines.push(body);
    }

    if let Some(attachments) = message.get("attachments").and_then(Value::as_array) {
        for attachment in attachments {
            if attachment.is_object() {
                let name = display_field(attachment, &["name", "filename"]);
                let size = field_display(attachment, "size");
                let mut parts = vec![name];
                if !size.is_empty() {
                    parts.push(format!("{size} bytes"));
                }
                let text = join_nonempty(&parts, " ");
                if !text.is_empty() {
                    lines.push(format!("attachment: {text}"));
                }
            } else {
                let text = scalar_display(attachment);
                if !text.is_empty() {
                    lines.push(format!("attachment: {text}"));
                }
            }
        }
    }
    lines.join("\n")
}

/// Render mail account rows as sanitized human lines.
pub fn format_mail_accounts_human(accounts: &[Value], caps: &TerminalCapabilities) -> String {
    if accounts.is_empty() {
        return "No mail accounts.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Mail accounts", caps)];
    for account in accounts {
        let first = join_nonempty(
            &[
                display_field(account, &["email_address", "email"]),
                display_field(account, &["display_name", "name"]),
                display_field(account, &["user_id"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        let mut details = Vec::new();
        let username = display_field(account, &["smtp_username"]);
        if !username.is_empty() {
            details.push(format!("smtp username {username}"));
        }
        match bool_field(account, "enabled") {
            Some(true) => details.push("enabled".to_owned()),
            Some(false) => details.push("disabled".to_owned()),
            None => {}
        }
        match bool_field(account, "has_password") {
            Some(true) => details.push("password set".to_owned()),
            Some(false) => details.push("no password".to_owned()),
            None => {}
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
    }
    lines.join("\n")
}

/// Render mail peer rows as sanitized human lines.
pub fn format_mail_peers_human(peers: &[Value], caps: &TerminalCapabilities) -> String {
    if peers.is_empty() {
        return "No mail peers.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Mail peers", caps)];
    for peer in peers {
        let first = join_nonempty(
            &[
                display_field(peer, &["id", "peer_id"]),
                display_field(peer, &["name"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        let mut details = Vec::new();
        let host = display_field(peer, &["host"]);
        let port = field_display(peer, "port");
        if !host.is_empty() && !port.is_empty() {
            details.push(format!("{host}:{port}"));
        } else if !host.is_empty() {
            details.push(host);
        } else {
            let base_url = display_field(peer, &["base_url", "url"]);
            if !base_url.is_empty() {
                details.push(base_url);
            }
        }
        let tls_mode = display_field(peer, &["tls_mode", "tls"]);
        if !tls_mode.is_empty() {
            details.push(tls_mode);
        }
        match bool_field(peer, "enabled") {
            Some(true) => details.push("enabled".to_owned()),
            Some(false) => details.push("disabled".to_owned()),
            None => {}
        }
        let domains = address_list(peer, "allowed_domains");
        if !domains.is_empty() {
            details.push(domains);
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Contacts rendering
// ---------------------------------------------------------------------------

/// Render contact rows as sanitized human lines.
pub fn format_contacts_human(contacts: &[Value], caps: &TerminalCapabilities) -> String {
    if contacts.is_empty() {
        return "No contacts.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Contacts", caps)];
    for contact in contacts {
        let first = join_nonempty(
            &[
                field_display(contact, "id"),
                display_field(contact, &["name"]),
                display_field(contact, &["email", "email_address"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        let mut details = Vec::new();
        for (label, keys) in [
            ("role", &["role"][..]),
            ("aliases", &["aliases"][..]),
            ("source", &["source"][..]),
            ("uses", &["use_count"][..]),
        ] {
            let text = display_field(contact, keys);
            if !text.is_empty() {
                details.push(format!("{label} {text}"));
            }
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Memory rendering
// ---------------------------------------------------------------------------

/// Render a memory list payload (`{"items": [...]}` or an array).
pub fn format_memory_human(value: &Value, caps: &TerminalCapabilities) -> String {
    let sep = separator(caps);
    let items = extract_array(value, &["items", "memories", "entries"]);
    if items.is_empty() {
        return "No memory items.".to_owned();
    }
    let mut lines = vec![heading("Memory", caps)];
    for item in &items {
        let first = join_nonempty(
            &[
                field_display(item, "id"),
                display_field(item, &["kind"]),
                display_field(item, &["key", "name"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        append_labeled_multiline(&mut lines, "value", field_multiline(item, "value"));
        let mut details = Vec::new();
        for (label, keys) in [
            ("target", &["target"][..]),
            ("bot", &["bot_id", "bot"][..]),
            ("inclusion", &["inclusion"][..]),
            ("updated", &["updated_at"][..]),
            ("created", &["created_at"][..]),
        ] {
            let text = display_field(item, keys);
            if !text.is_empty() {
                details.push(format!("{label} {text}"));
            }
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
    }
    lines.join("\n")
}

/// Render memory journal entries as sanitized human lines.
pub fn format_memory_journal_human(entries: &[Value], caps: &TerminalCapabilities) -> String {
    if entries.is_empty() {
        return "No memory journal entries.".to_owned();
    }
    let sep = separator(caps);
    let mut lines = vec![heading("Memory journal", caps)];
    for entry in entries {
        let first = join_nonempty(
            &[
                display_field(entry, &["journal_id", "id"]),
                display_field(entry, &["action", "kind", "op"]),
            ],
            sep,
        );
        lines.push(if first.is_empty() {
            none_mark(caps).to_owned()
        } else {
            first
        });
        let mut details = Vec::new();
        for (label, keys) in [
            ("target", &["target"][..]),
            ("key", &["key"][..]),
            ("created", &["created_at", "at"][..]),
        ] {
            let text = display_field(entry, keys);
            if !text.is_empty() {
                details.push(format!("{label} {text}"));
            }
        }
        if !details.is_empty() {
            lines.push(format!("  {}", details.join(sep)));
        }
        for label in ["summary", "value", "error"] {
            append_labeled_multiline(&mut lines, label, field_multiline(entry, label));
        }
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Command dispatch
// ---------------------------------------------------------------------------

async fn dispatch_routines(
    client: &DaemonClient,
    command: &RoutinesCommand,
    caps: &TerminalCapabilities,
) -> Result<CommandOutput, WorkspaceCliError> {
    match command {
        RoutinesCommand::List { bot } => {
            let items = client.list_routines(bot.as_deref()).await?;
            let human = format_routines_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "routines": items }),
                human,
            })
        }
        RoutinesCommand::Create { file } => {
            let request: CreateRoutineRequest = read_json_file(file)?;
            let value = client.create_routine(&request).await?;
            let human = format_value_human("Routine created", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        RoutinesCommand::Patch { id, file } => {
            let request: PatchRoutineRequest = read_json_file(file)?;
            let value = client.patch_routine(id, &request).await?;
            let human = format_value_human("Routine updated", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        RoutinesCommand::Delete { id } => {
            let value = client.delete_routine(id).await?;
            let human = format_value_human("Routine deleted", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        RoutinesCommand::Run { id } => {
            let value = client.run_routine_now(id).await?;
            let human = format_value_human("Routine run started", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        RoutinesCommand::Runs { id, limit } => {
            let items = client.list_routine_runs(id, *limit).await?;
            let human = format_routine_runs_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "runs": items }),
                human,
            })
        }
    }
}

async fn dispatch_inbox(
    client: &DaemonClient,
    command: &InboxCommand,
    caps: &TerminalCapabilities,
) -> Result<CommandOutput, WorkspaceCliError> {
    match command {
        InboxCommand::List { tab, limit } => {
            let value = client.list_inbox(tab.as_deref(), *limit).await?;
            let human = format_inbox_human(&value, caps);
            Ok(CommandOutput { json: value, human })
        }
        InboxCommand::Resolve { id, allow, deny } => {
            if *allow == *deny {
                return Err(WorkspaceCliError::usage(
                    "invalid_input",
                    "resolve requires exactly one of --allow or --deny",
                ));
            }
            let value = execute_inbox_resolve(client, id, *allow, caps.stdin_tty, || {
                let mut line = String::new();
                let _ = io::stdin().read_line(&mut line);
                line
            })
            .await?;
            let title = if *allow {
                "Inbox item approved"
            } else {
                "Inbox item denied"
            };
            let human = format_value_human(title, &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        InboxCommand::BriefGet { date } => {
            let validated = match date {
                Some(raw) => Some(validate_brief_date(raw)?),
                None => None,
            };
            let value = client.get_inbox_brief(validated.as_deref()).await?;
            let human = format_inbox_brief_human(&value, caps);
            Ok(CommandOutput { json: value, human })
        }
        InboxCommand::BriefSave { date, file } => {
            let validated = validate_brief_date(date)?;
            let sections: Value = read_json_file(file)?;
            if !sections.is_object() {
                return Err(WorkspaceCliError::usage(
                    "invalid_json",
                    "brief sections file must contain a JSON object",
                ));
            }
            let value = client.save_inbox_brief(&validated, &sections).await?;
            let human = format_value_human("Inbox brief saved", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
    }
}

async fn dispatch_mail(
    client: &DaemonClient,
    command: &MailCommand,
    caps: &TerminalCapabilities,
) -> Result<CommandOutput, WorkspaceCliError> {
    match command {
        MailCommand::List { limit } => {
            let value = client.list_mail_messages(None, None, *limit).await?;
            let human = format_mail_messages_human(&value, caps);
            Ok(CommandOutput { json: value, human })
        }
        MailCommand::Show { id } => {
            let value = client.get_mail_message(id).await?;
            let human = format_mail_message_human(&value, caps);
            Ok(CommandOutput { json: value, human })
        }
        MailCommand::Read { id } => {
            let value = client.mark_mail_read(id).await?;
            let human = format_value_human("Mail marked read", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        MailCommand::Accounts => {
            let items = client.list_mail_accounts().await?;
            let human = format_mail_accounts_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "accounts": items }),
                human,
            })
        }
        MailCommand::Peers => {
            let items = client.list_mail_peers().await?;
            let human = format_mail_peers_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "peers": items }),
                human,
            })
        }
        MailCommand::Test => {
            let value = client.test_mail_connection(None, None).await?;
            let human = format_value_human("Mail connection test", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
    }
}

async fn dispatch_contacts(
    client: &DaemonClient,
    command: &ContactsCommand,
    caps: &TerminalCapabilities,
) -> Result<CommandOutput, WorkspaceCliError> {
    match command {
        ContactsCommand::List { q } => {
            let items = client.list_contacts(q.as_deref()).await?;
            let human = format_contacts_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "contacts": items }),
                human,
            })
        }
        ContactsCommand::Add { file } => {
            let request: CreateContactRequest = read_json_file(file)?;
            let value = client.add_contact(&request).await?;
            let human = format_value_human("Contact added", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        ContactsCommand::Patch { id, file } => {
            let request: PatchContactRequest = read_json_file(file)?;
            let value = client.patch_contact(*id, &request).await?;
            let human = format_value_human("Contact updated", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
        ContactsCommand::Delete { id } => {
            let value = client.delete_contact(*id).await?;
            let human = format_value_human("Contact deleted", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
    }
}

async fn dispatch_memory(
    client: &DaemonClient,
    command: &MemoryCommand,
    caps: &TerminalCapabilities,
) -> Result<CommandOutput, WorkspaceCliError> {
    match command {
        MemoryCommand::List => {
            let value = client.get_memory_v2(None).await?;
            let human = format_memory_human(&value, caps);
            Ok(CommandOutput { json: value, human })
        }
        MemoryCommand::Journal { limit } => {
            let items = client.list_memory_journal(*limit).await?;
            let human = format_memory_journal_human(&items, caps);
            Ok(CommandOutput {
                json: json!({ "entries": items }),
                human,
            })
        }
        MemoryCommand::Undo { journal_id } => {
            let value = client.undo_memory_journal(journal_id).await?;
            let human = format_value_human("Memory undo", &value, caps);
            Ok(CommandOutput { json: value, human })
        }
    }
}

// ---------------------------------------------------------------------------
// Entrypoints
// ---------------------------------------------------------------------------

/// Entrypoint for `sovereign routines`.
pub async fn run_routines_cli(cfg: &SovereignConfig, args: RoutinesCliArgs) -> ExitCode {
    run_routines_cli_with_caps(cfg, args, &TerminalCapabilities::detect()).await
}

/// `run_routines_cli` with explicit base terminal capabilities (tests pass
/// synthetic caps; `--no-color` / `--ascii` in `args` still apply on top).
pub async fn run_routines_cli_with_caps(
    cfg: &SovereignConfig,
    args: RoutinesCliArgs,
    base_caps: &TerminalCapabilities,
) -> ExitCode {
    let caps = effective_caps(*base_caps, args.no_color, args.ascii);
    let client = match make_client(cfg, args.url.as_deref(), args.token.as_deref(), args.port) {
        Ok(client) => client,
        Err(err) => return print_error(&err, args.json),
    };
    match dispatch_routines(&client, &args.command, &caps).await {
        Ok(output) => print_success(output, args.json),
        Err(err) => print_error(&err, args.json),
    }
}

/// Entrypoint for `sovereign inbox`.
pub async fn run_inbox_cli(cfg: &SovereignConfig, args: InboxCliArgs) -> ExitCode {
    run_inbox_cli_with_caps(cfg, args, &TerminalCapabilities::detect()).await
}

/// `run_inbox_cli` with explicit base terminal capabilities. The base caps
/// supply `stdin_tty`, which gates strict inbox approvals: tests pass
/// `stdin_tty: false` to exercise the fail-closed path deterministically.
pub async fn run_inbox_cli_with_caps(
    cfg: &SovereignConfig,
    args: InboxCliArgs,
    base_caps: &TerminalCapabilities,
) -> ExitCode {
    let caps = effective_caps(*base_caps, args.no_color, args.ascii);
    let client = match make_client(cfg, args.url.as_deref(), args.token.as_deref(), args.port) {
        Ok(client) => client,
        Err(err) => return print_error(&err, args.json),
    };
    match dispatch_inbox(&client, &args.command, &caps).await {
        Ok(output) => print_success(output, args.json),
        Err(err) => print_error(&err, args.json),
    }
}

/// Entrypoint for `sovereign mail`.
pub async fn run_mail_cli(cfg: &SovereignConfig, args: MailCliArgs) -> ExitCode {
    run_mail_cli_with_caps(cfg, args, &TerminalCapabilities::detect()).await
}

/// `run_mail_cli` with explicit base terminal capabilities.
pub async fn run_mail_cli_with_caps(
    cfg: &SovereignConfig,
    args: MailCliArgs,
    base_caps: &TerminalCapabilities,
) -> ExitCode {
    let caps = effective_caps(*base_caps, args.no_color, args.ascii);
    let client = match make_client(cfg, args.url.as_deref(), args.token.as_deref(), args.port) {
        Ok(client) => client,
        Err(err) => return print_error(&err, args.json),
    };
    match dispatch_mail(&client, &args.command, &caps).await {
        Ok(output) => print_success(output, args.json),
        Err(err) => print_error(&err, args.json),
    }
}

/// Entrypoint for `sovereign contacts`.
pub async fn run_contacts_cli(cfg: &SovereignConfig, args: ContactsCliArgs) -> ExitCode {
    run_contacts_cli_with_caps(cfg, args, &TerminalCapabilities::detect()).await
}

/// `run_contacts_cli` with explicit base terminal capabilities.
pub async fn run_contacts_cli_with_caps(
    cfg: &SovereignConfig,
    args: ContactsCliArgs,
    base_caps: &TerminalCapabilities,
) -> ExitCode {
    let caps = effective_caps(*base_caps, args.no_color, args.ascii);
    let client = match make_client(cfg, args.url.as_deref(), args.token.as_deref(), args.port) {
        Ok(client) => client,
        Err(err) => return print_error(&err, args.json),
    };
    match dispatch_contacts(&client, &args.command, &caps).await {
        Ok(output) => print_success(output, args.json),
        Err(err) => print_error(&err, args.json),
    }
}

/// Entrypoint for `sovereign memory`.
pub async fn run_memory_cli(cfg: &SovereignConfig, args: MemoryCliArgs) -> ExitCode {
    run_memory_cli_with_caps(cfg, args, &TerminalCapabilities::detect()).await
}

/// `run_memory_cli` with explicit base terminal capabilities.
pub async fn run_memory_cli_with_caps(
    cfg: &SovereignConfig,
    args: MemoryCliArgs,
    base_caps: &TerminalCapabilities,
) -> ExitCode {
    let caps = effective_caps(*base_caps, args.no_color, args.ascii);
    let client = match make_client(cfg, args.url.as_deref(), args.token.as_deref(), args.port) {
        Ok(client) => client,
        Err(err) => return print_error(&err, args.json),
    };
    match dispatch_memory(&client, &args.command, &caps).await {
        Ok(output) => print_success(output, args.json),
        Err(err) => print_error(&err, args.json),
    }
}
