//! Typed `sovereign code` CLI commands backed by `daemon_client::code` and `daemon_client::reconnect`.
//!
//! Covers workspace config, sessions, files, search, optimistic-locked editor read/save,
//! cancel, streaming `ask`, and supervised `events` replay. Interactive PTY is excluded
//! on Linux per `docs/cli-tui/PLAN.md`.

use crate::cli_output::{
    sanitize_multiline_text, sanitize_terminal_text, CliExit, JsonErrorEnvelope, NdjsonEvent,
    OutputMode, TerminalCapabilities, ENVELOPE_VERSION,
};
use crate::config::SovereignConfig;
use crate::daemon_client::code::{
    CodeConfigInfo, CodeFileReadResult, CodeFileSaveResult, CodeFilesResponse, CodeMessageRequest,
    CodeSearchResult, CodeSessionInfo, CodeStreamEvent, CodeStreamUpdate, SaveCodeFileRequest,
};
use crate::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use crate::daemon_client::{connect_or_start, ApiError, ConnectionOptions, DaemonClient};
use clap::{Args, Subcommand};
use console::Style;
use serde::Serialize;
use serde_json::{json, Value};
use sovereign_types::SovereignError;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use tokio::sync::{mpsc, watch};

const MIN_RULE_WIDTH: usize = 44;
const MAX_RULE_WIDTH: usize = 80;

/// CLI flags and subcommands for `sovereign code`.
#[derive(Debug, Clone, Args)]
pub struct CodeCliArgs {
    #[command(subcommand)]
    pub command: CodeCommand,

    /// Emit a single machine-readable JSON object (`"v": 1`) on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Emit newline-delimited versioned event JSON (`"v": 1`) on stdout for streaming commands.
    #[arg(long, global = true)]
    pub ndjson: bool,

    /// Attach to an explicit daemon URL (e.g. http://127.0.0.1:7341).
    #[arg(long, global = true)]
    pub url: Option<String>,

    /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
    #[arg(long, global = true)]
    pub token: Option<String>,

    /// Override target daemon port.
    #[arg(long, global = true)]
    pub port: Option<u16>,

    /// Fail closed if no daemon is listening instead of auto-starting one.
    #[arg(long, global = true)]
    pub connect_only: bool,

    /// Disable ANSI color escapes in human output.
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Use ASCII-only punctuation and rules in human output.
    #[arg(long, global = true)]
    pub ascii: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum CodeCommand {
    /// Show Code workspace configuration.
    Config,
    /// List active Code sessions.
    Sessions,
    /// Create a new Code session.
    New {
        /// Optional workspace directory path.
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Show details for a Code session.
    Show {
        /// Code session identifier.
        session_id: String,
    },
    /// List files in a Code session workspace.
    Files {
        /// Code session identifier.
        session_id: String,
        /// Optional relative subdirectory path.
        #[arg(long)]
        path: Option<String>,
    },
    /// Search text across files in a Code session workspace.
    Search {
        /// Code session identifier.
        session_id: String,
        /// Search query string.
        query: String,
    },
    /// Read a file and its current SHA-256 hash from a Code session workspace.
    Read {
        /// Code session identifier.
        session_id: String,
        /// Relative file path inside the session workspace.
        path: String,
    },
    /// Save a local file into the Code session workspace with optimistic SHA-256 locking.
    Save {
        /// Code session identifier.
        session_id: String,
        /// Relative destination path inside the session workspace.
        path: String,
        /// Local source file whose contents will be saved.
        #[arg(long)]
        from: PathBuf,
        /// Expected current file SHA-256 for optimistic concurrency control.
        #[arg(long = "base-sha256")]
        base_sha256: String,
    },
    /// Cancel the active turn for a Code session.
    Cancel {
        /// Code session identifier.
        session_id: String,
    },
    /// Send a message to a Code session and stream the response.
    Ask {
        /// Code session identifier.
        session_id: String,
        /// Prompt message to send.
        message: String,
    },
    /// Stream supervised replay events for a Code session until turn completion.
    Events {
        /// Code session identifier.
        session_id: String,
    },
}

#[derive(Debug, Clone, Serialize)]
struct JsonOkEnvelope<T: Serialize> {
    v: u8,
    ok: bool,
    #[serde(flatten)]
    data: T,
}

#[derive(Debug, Clone, Serialize)]
struct StreamSummary {
    v: u8,
    ok: bool,
    session_id: String,
    last_seq: Option<i64>,
    event_count: usize,
    terminal_event: Option<String>,
    text: String,
    gap_count: usize,
    reconnect_count: usize,
    error: Option<StreamErrorSummary>,
}

#[derive(Debug, Clone, Serialize)]
struct StreamErrorSummary {
    code: String,
    message: String,
}

/// Resolve output mode from `--json` and `--ndjson` flags.
pub const fn resolve_output_mode(json: bool, ndjson: bool) -> OutputMode {
    if ndjson {
        OutputMode::Ndjson
    } else if json {
        OutputMode::Json
    } else {
        OutputMode::Human
    }
}

/// Build effective terminal capabilities applying `--no-color` and `--ascii` overrides.
pub fn resolve_capabilities(no_color: bool, ascii: bool) -> TerminalCapabilities {
    let mut caps = TerminalCapabilities::detect();
    if no_color {
        caps.color = false;
    }
    if ascii {
        caps.unicode = false;
    }
    caps
}

/// Map a daemon [`ApiError`] to the canonical CLI exit code contract.
pub fn map_api_error_exit(err: &ApiError) -> CliExit {
    if err.is_code_disabled() || (err.status == 0 && err.code == "connection") {
        CliExit::Usage
    } else {
        CliExit::Failed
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

fn write_json_line<T: Serialize>(out: &mut impl Write, value: &T) -> io::Result<()> {
    let line =
        serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    writeln!(out, "{line}")?;
    out.flush()
}

fn write_ok_json<T: Serialize>(out: &mut impl Write, data: T) -> io::Result<()> {
    write_json_line(
        out,
        &JsonOkEnvelope {
            v: ENVELOPE_VERSION,
            ok: true,
            data,
        },
    )
}

fn emit_error(mode: OutputMode, code: &str, message: &str, status: Option<u16>) {
    let mut stderr = io::stderr().lock();
    if mode.is_machine() {
        let env = JsonErrorEnvelope::new(code, message, status);
        if let Ok(line) = env.to_json_line() {
            let _ = writeln!(stderr, "{line}");
        }
    } else {
        let safe_code = sanitize_terminal_text(code);
        let safe_msg = sanitize_terminal_text(message);
        let _ = writeln!(stderr, "code error ({safe_code}): {safe_msg}");
    }
}

fn handle_write_err(mode: OutputMode, err: io::Error) -> CliExit {
    if err.kind() == io::ErrorKind::BrokenPipe {
        CliExit::Ok
    } else {
        emit_error(mode, "output_error", &err.to_string(), None);
        CliExit::Failed
    }
}

fn rule_line(width: usize, unicode: bool) -> String {
    let ch = if unicode { '\u{2500}' } else { '-' };
    std::iter::repeat_n(ch, width.clamp(MIN_RULE_WIDTH, MAX_RULE_WIDTH)).collect()
}

/// Format Code configuration for human display with full escape sanitization.
pub fn format_code_config_human(info: &CodeConfigInfo, caps: &TerminalCapabilities) -> String {
    let mut out = String::new();
    let state = if info.enabled { "enabled" } else { "disabled" };
    let state_styled = if info.enabled {
        paint(state, caps.color, |s| s.green().bold())
    } else {
        paint(state, caps.color, |s| s.yellow().bold())
    };
    out.push_str(&format!(
        "{}  {}\n",
        paint("Code Workspace", caps.color, |s| s.bold()),
        state_styled
    ));
    out.push_str(&paint(&rule_line(52, caps.unicode), caps.color, |s| s.dim()));
    out.push('\n');
    out.push_str(&format!(
        "Repo Root       {}\n",
        sanitize_terminal_text(&info.repo_root)
    ));
    out.push_str(&format!("Context Window  {}\n", info.context_window));
    if let Some(is_admin) = info.is_admin {
        out.push_str(&format!("Admin           {}\n", if is_admin { "yes" } else { "no" }));
    }
    out
}

/// Format a list of Code sessions for human display with full escape sanitization.
pub fn format_code_sessions_human(
    sessions: &[CodeSessionInfo],
    caps: &TerminalCapabilities,
) -> String {
    if sessions.is_empty() {
        return "No code sessions.\n".to_owned();
    }
    let mut out = String::new();
    out.push_str(&paint(
        &format!("Code Sessions ({})\n", sessions.len()),
        caps.color,
        |s| s.bold(),
    ));
    out.push_str(&paint(&rule_line(60, caps.unicode), caps.color, |s| s.dim()));
    out.push('\n');
    for session in sessions {
        let id = sanitize_terminal_text(&session.session_id);
        let root = sanitize_terminal_text(&session.repo_root);
        let active_tag = match session.active {
            Some(true) => " [active]",
            Some(false) => " [idle]",
            None => "",
        };
        let branch = session
            .git_branch
            .as_deref()
            .map(sanitize_terminal_text)
            .filter(|s| !s.is_empty())
            .map(|b| format!(" ({b})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{}{}{}\n  {}\n",
            paint(&id, caps.color, |s| s.cyan().bold()),
            paint(active_tag, caps.color, |s| s.green()),
            paint(&branch, caps.color, |s| s.dim()),
            root
        ));
    }
    out
}

/// Format a single Code session for human display with full escape sanitization.
pub fn format_code_session_human(
    session: &CodeSessionInfo,
    caps: &TerminalCapabilities,
) -> String {
    let none = if caps.unicode { "\u{2014}" } else { "-" };
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n",
        paint("Session", caps.color, |s| s.bold()),
        paint(
            &sanitize_terminal_text(&session.session_id),
            caps.color,
            |s| s.cyan().bold()
        )
    ));
    out.push_str(&paint(&rule_line(52, caps.unicode), caps.color, |s| s.dim()));
    out.push('\n');
    out.push_str(&format!(
        "Repo Root   {}\n",
        sanitize_terminal_text(&session.repo_root)
    ));
    let branch = session
        .git_branch
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| none.to_owned());
    out.push_str(&format!("Branch      {branch}\n"));
    let pinned = session
        .pinned_file
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| none.to_owned());
    out.push_str(&format!("Pinned      {pinned}\n"));
    let created = session
        .created_at
        .as_deref()
        .map(sanitize_terminal_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| none.to_owned());
    out.push_str(&format!("Created     {created}\n"));
    let active = match session.active {
        Some(true) => "active",
        Some(false) => "idle",
        None => none,
    };
    out.push_str(&format!("State       {active}\n"));
    out
}

/// Format workspace file listing for human display with full escape sanitization.
pub fn format_code_files_human(resp: &CodeFilesResponse, caps: &TerminalCapabilities) -> String {
    let mut out = String::new();
    let header_path = if resp.path.trim().is_empty() {
        "."
    } else {
        resp.path.trim()
    };
    out.push_str(&format!(
        "{}  {} ({})\n",
        paint("Files", caps.color, |s| s.bold()),
        sanitize_terminal_text(header_path),
        sanitize_terminal_text(&resp.session_id)
    ));
    out.push_str(&paint(&rule_line(52, caps.unicode), caps.color, |s| s.dim()));
    out.push('\n');
    let list = if !resp.files.is_empty() {
        &resp.files
    } else {
        &resp.entries
    };
    if list.is_empty() {
        out.push_str("(empty)\n");
    } else {
        for item in list {
            out.push_str(&sanitize_terminal_text(item));
            out.push('\n');
        }
    }
    if resp.truncated {
        out.push_str(&paint(
            "(results truncated)\n",
            caps.color,
            |s| s.yellow(),
        ));
    }
    out
}

/// Format search results for human display with full escape sanitization.
pub fn format_code_search_human(resp: &CodeSearchResult, caps: &TerminalCapabilities) -> String {
    if resp.matches.is_empty() {
        return "No matches.\n".to_owned();
    }
    let mut out = String::new();
    for m in &resp.matches {
        let loc = format!(
            "{}:{}:{}",
            sanitize_terminal_text(&m.path),
            m.line,
            m.column
        );
        out.push_str(&format!(
            "{}  {}\n",
            paint(&loc, caps.color, |s| s.cyan()),
            sanitize_terminal_text(&m.text)
        ));
    }
    if resp.truncated {
        out.push_str(&paint(
            "(results truncated)\n",
            caps.color,
            |s| s.yellow(),
        ));
    }
    out
}

/// Format a file read result for human display, preserving newlines while stripping escapes.
pub fn format_code_file_read_human(
    resp: &CodeFileReadResult,
    caps: &TerminalCapabilities,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}  ({} bytes)\n",
        paint("File", caps.color, |s| s.bold()),
        sanitize_terminal_text(&resp.path),
        resp.size
    ));
    out.push_str(&format!(
        "sha256: {}\n",
        sanitize_terminal_text(&resp.sha256)
    ));
    out.push_str(&paint(&rule_line(52, caps.unicode), caps.color, |s| s.dim()));
    out.push('\n');
    let body = sanitize_multiline_text(&resp.content);
    out.push_str(&body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Format a file save result for human display.
pub fn format_code_file_save_human(
    resp: &CodeFileSaveResult,
    caps: &TerminalCapabilities,
) -> String {
    format!(
        "{} {} (sha256={}, size={} bytes)\n",
        paint("saved", caps.color, |s| s.green().bold()),
        sanitize_terminal_text(&resp.path),
        sanitize_terminal_text(&resp.sha256),
        resp.size
    )
}

fn extract_event_text(ev: &CodeStreamEvent) -> Option<String> {
    ev.data
        .get("delta")
        .or_else(|| ev.data.get("text"))
        .or_else(|| ev.data.get("content"))
        .or_else(|| ev.data.get("message"))
        .or_else(|| ev.data.get("summary"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn is_error_event(name: &str) -> bool {
    matches!(name, "code.error" | "error")
}

fn is_terminal_event(name: &str) -> bool {
    matches!(name, "code.turn.completed" | "code.error" | "done" | "error")
}

fn is_text_delta_event(name: &str) -> bool {
    matches!(name, "code.delta" | "token" | "delta" | "text")
}

/// Execute a parsed [`CodeCliArgs`] against a connected [`DaemonClient`], writing output to `out`.
pub async fn execute_code_command<W: Write>(
    client: &DaemonClient,
    args: &CodeCliArgs,
    caps: &TerminalCapabilities,
    out: &mut W,
) -> CliExit {
    execute_code_command_with_policy(client, args, caps, ReconnectPolicy::default(), out).await
}

/// Same as [`execute_code_command`], accepting an explicit [`ReconnectPolicy`] for `events`.
pub async fn execute_code_command_with_policy<W: Write>(
    client: &DaemonClient,
    args: &CodeCliArgs,
    caps: &TerminalCapabilities,
    reconnect_policy: ReconnectPolicy,
    out: &mut W,
) -> CliExit {
    if args.json && args.ndjson {
        emit_error(
            OutputMode::Json,
            "conflicting_flags",
            "--json and --ndjson cannot be combined",
            None,
        );
        return CliExit::Usage;
    }
    let mode = resolve_output_mode(args.json, args.ndjson);

    match &args.command {
        CodeCommand::Config => match client.code_config().await {
            Ok(Some(info)) => {
                let res = if mode.is_machine() {
                    write_ok_json(out, json!({ "config": info }))
                } else {
                    write!(out, "{}", format_code_config_human(&info, caps)).and_then(|()| out.flush())
                };
                res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
            }
            Ok(None) => {
                emit_error(
                    mode,
                    "code_disabled",
                    "code workspace is disabled on the daemon",
                    Some(404),
                );
                CliExit::Usage
            }
            Err(err) => {
                emit_error(mode, &err.code, &err.message, (err.status != 0).then_some(err.status));
                map_api_error_exit(&err)
            }
        },
        CodeCommand::Sessions => match client.list_code_sessions().await {
            Ok(sessions) => {
                let res = if mode.is_machine() {
                    write_ok_json(out, json!({ "sessions": sessions }))
                } else {
                    write!(out, "{}", format_code_sessions_human(&sessions, caps))
                        .and_then(|()| out.flush())
                };
                res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
            }
            Err(err) => {
                emit_error(mode, &err.code, &err.message, (err.status != 0).then_some(err.status));
                map_api_error_exit(&err)
            }
        },
        CodeCommand::New { workspace } => {
            match client.create_code_session(workspace.as_deref()).await {
                Ok(session) => {
                    let res = if mode.is_machine() {
                        write_ok_json(out, json!({ "session": session }))
                    } else {
                        write!(out, "{}", format_code_session_human(&session, caps))
                            .and_then(|()| out.flush())
                    };
                    res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
                }
                Err(err) => {
                    emit_error(
                        mode,
                        &err.code,
                        &err.message,
                        (err.status != 0).then_some(err.status),
                    );
                    map_api_error_exit(&err)
                }
            }
        }
        CodeCommand::Show { session_id } => match client.get_code_session(session_id).await {
            Ok(session) => {
                let res = if mode.is_machine() {
                    write_ok_json(out, json!({ "session": session }))
                } else {
                    write!(out, "{}", format_code_session_human(&session, caps))
                        .and_then(|()| out.flush())
                };
                res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
            }
            Err(err) => {
                emit_error(mode, &err.code, &err.message, (err.status != 0).then_some(err.status));
                map_api_error_exit(&err)
            }
        },
        CodeCommand::Files { session_id, path } => {
            match client
                .list_code_files(session_id, path.as_deref(), None)
                .await
            {
                Ok(resp) => {
                    let res = if mode.is_machine() {
                        write_ok_json(out, &resp)
                    } else {
                        write!(out, "{}", format_code_files_human(&resp, caps))
                            .and_then(|()| out.flush())
                    };
                    res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
                }
                Err(err) => {
                    emit_error(
                        mode,
                        &err.code,
                        &err.message,
                        (err.status != 0).then_some(err.status),
                    );
                    map_api_error_exit(&err)
                }
            }
        }
        CodeCommand::Search { session_id, query } => {
            match client.search_code(session_id, query, false).await {
                Ok(resp) => {
                    let res = if mode.is_machine() {
                        write_ok_json(out, &resp)
                    } else {
                        write!(out, "{}", format_code_search_human(&resp, caps))
                            .and_then(|()| out.flush())
                    };
                    res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
                }
                Err(err) => {
                    emit_error(
                        mode,
                        &err.code,
                        &err.message,
                        (err.status != 0).then_some(err.status),
                    );
                    map_api_error_exit(&err)
                }
            }
        }
        CodeCommand::Read { session_id, path } => match client.get_code_file(session_id, path).await
        {
            Ok(resp) => {
                let res = if mode.is_machine() {
                    write_ok_json(out, &resp)
                } else {
                    write!(out, "{}", format_code_file_read_human(&resp, caps))
                        .and_then(|()| out.flush())
                };
                res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
            }
            Err(err) => {
                emit_error(mode, &err.code, &err.message, (err.status != 0).then_some(err.status));
                map_api_error_exit(&err)
            }
        },
        CodeCommand::Save {
            session_id,
            path,
            from,
            base_sha256,
        } => {
            let trimmed_sha = base_sha256.trim();
            if trimmed_sha.is_empty() {
                emit_error(
                    mode,
                    "invalid_base_sha256",
                    "--base-sha256 must not be empty",
                    None,
                );
                return CliExit::Usage;
            }
            let content = match std::fs::read_to_string(from) {
                Ok(c) => c,
                Err(err) => {
                    emit_error(
                        mode,
                        "read_local_file_failed",
                        &format!("failed to read {}: {err}", from.display()),
                        None,
                    );
                    return CliExit::Usage;
                }
            };
            let req = SaveCodeFileRequest {
                path: path.clone(),
                content,
                base_sha256: Some(trimmed_sha.to_owned()),
            };
            match client.save_code_file(session_id, &req).await {
                Ok(resp) => {
                    let res = if mode.is_machine() {
                        write_ok_json(out, &resp)
                    } else {
                        write!(out, "{}", format_code_file_save_human(&resp, caps))
                            .and_then(|()| out.flush())
                    };
                    res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
                }
                Err(err) => {
                    emit_error(
                        mode,
                        &err.code,
                        &err.message,
                        (err.status != 0).then_some(err.status),
                    );
                    map_api_error_exit(&err)
                }
            }
        }
        CodeCommand::Cancel { session_id } => match client.cancel_code_session(session_id).await {
            Ok(()) => {
                let res = if mode.is_machine() {
                    write_ok_json(
                        out,
                        json!({ "session_id": session_id, "cancelled": true }),
                    )
                } else {
                    writeln!(out, "cancelled {}", sanitize_terminal_text(session_id))
                        .and_then(|()| out.flush())
                };
                res.map_or_else(|e| handle_write_err(mode, e), |()| CliExit::Ok)
            }
            Err(err) => {
                emit_error(mode, &err.code, &err.message, (err.status != 0).then_some(err.status));
                map_api_error_exit(&err)
            }
        },
        CodeCommand::Ask {
            session_id,
            message,
        } => run_ask_stream(client, session_id, message, mode, caps, out).await,
        CodeCommand::Events { session_id } => {
            run_events_stream(client, session_id, mode, caps, reconnect_policy, out).await
        }
    }
}

async fn run_ask_stream<W: Write>(
    client: &DaemonClient,
    session_id: &str,
    message: &str,
    mode: OutputMode,
    caps: &TerminalCapabilities,
    out: &mut W,
) -> CliExit {
    let req = CodeMessageRequest {
        prompt: message.to_owned(),
        model_id: None,
        enable_thinking: false,
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<CodeStreamUpdate>();
    let client_owned = client.clone();
    let sid = session_id.to_owned();
    let task = tokio::spawn(async move { client_owned.stream_code_message(&sid, &req, tx).await });

    let mut summary = StreamSummary {
        v: ENVELOPE_VERSION,
        ok: true,
        session_id: session_id.to_owned(),
        last_seq: None,
        event_count: 0,
        terminal_event: None,
        text: String::new(),
        gap_count: 0,
        reconnect_count: 0,
        error: None,
    };
    let mut human_inline_open = false;

    loop {
        let update = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                task.abort();
                if mode == OutputMode::Human && human_inline_open {
                    let _ = writeln!(out);
                    let _ = out.flush();
                }
                return CliExit::Cancelled;
            }
            item = rx.recv() => match item {
                Some(u) => u,
                None => break,
            }
        };

        match update {
            CodeStreamUpdate::Event(ev) => {
                summary.event_count += 1;
                if let Some(seq) = ev.seq {
                    summary.last_seq = Some(seq);
                }
                if let Some(txt) = extract_event_text(&ev) {
                    if is_text_delta_event(&ev.event)
                        || (summary.text.is_empty() && !is_error_event(&ev.event))
                    {
                        summary.text.push_str(&txt);
                    }
                }
                if is_terminal_event(&ev.event) {
                    summary.terminal_event = Some(ev.event.clone());
                }
                if is_error_event(&ev.event) {
                    let msg = extract_event_text(&ev).unwrap_or_else(|| ev.data.to_string());
                    let code = ev
                        .data
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("code_error")
                        .to_owned();
                    summary.ok = false;
                    summary.error = Some(StreamErrorSummary { code, message: msg });
                }

                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(ev.seq, ev.event, ev.data);
                        if let Err(err) = write_json_line(out, &nd) {
                            task.abort();
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if let Err(err) =
                            write_human_code_event(out, &ev, caps, &mut human_inline_open)
                        {
                            task.abort();
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            CodeStreamUpdate::Error { code, message } => {
                summary.ok = false;
                summary.error = Some(StreamErrorSummary {
                    code: code.clone(),
                    message: message.clone(),
                });
                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(
                            None,
                            "error",
                            json!({ "code": code, "message": message }),
                        );
                        if let Err(err) = write_json_line(out, &nd) {
                            task.abort();
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if human_inline_open {
                            let _ = writeln!(out);
                            human_inline_open = false;
                        }
                        let line = format!(
                            "{} {}: {}\n",
                            paint("[error]", caps.color, |s| s.red().bold()),
                            sanitize_terminal_text(&code),
                            sanitize_terminal_text(&message)
                        );
                        if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                            task.abort();
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            CodeStreamUpdate::StreamEnded => break,
        }
    }

    let _ = task.await;

    match mode {
        OutputMode::Json => {
            if let Err(err) = write_json_line(out, &summary) {
                return handle_write_err(mode, err);
            }
        }
        OutputMode::Human => {
            if human_inline_open {
                if let Err(err) = writeln!(out).and_then(|()| out.flush()) {
                    return handle_write_err(mode, err);
                }
            }
        }
        OutputMode::Ndjson => {}
    }

    if summary.ok {
        CliExit::Ok
    } else {
        CliExit::Failed
    }
}

async fn run_events_stream<W: Write>(
    client: &DaemonClient,
    session_id: &str,
    mode: OutputMode,
    caps: &TerminalCapabilities,
    policy: ReconnectPolicy,
    out: &mut W,
) -> CliExit {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, mut rx) = mpsc::unbounded_channel::<SupervisedUpdate<CodeStreamEvent>>();
    let client_owned = client.clone();
    let sid = session_id.to_owned();
    let task = tokio::spawn(async move {
        client_owned
            .stream_code_events_supervised(&sid, 0, policy, cancel_rx, tx)
            .await
    });

    let mut summary = StreamSummary {
        v: ENVELOPE_VERSION,
        ok: true,
        session_id: session_id.to_owned(),
        last_seq: None,
        event_count: 0,
        terminal_event: None,
        text: String::new(),
        gap_count: 0,
        reconnect_count: 0,
        error: None,
    };
    let mut human_inline_open = false;

    loop {
        let update = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                let _ = cancel_tx.send(true);
                let _ = task.await;
                if mode == OutputMode::Human && human_inline_open {
                    let _ = writeln!(out);
                    let _ = out.flush();
                }
                return CliExit::Cancelled;
            }
            item = rx.recv() => match item {
                Some(u) => u,
                None => break,
            }
        };

        match update {
            SupervisedUpdate::Event(ev) => {
                summary.event_count += 1;
                if let Some(seq) = ev.seq {
                    summary.last_seq = Some(seq);
                }
                if let Some(txt) = extract_event_text(&ev) {
                    if is_text_delta_event(&ev.event) {
                        summary.text.push_str(&txt);
                    }
                }
                if is_terminal_event(&ev.event) {
                    summary.terminal_event = Some(ev.event.clone());
                }
                if is_error_event(&ev.event) {
                    let msg = extract_event_text(&ev).unwrap_or_else(|| ev.data.to_string());
                    let code = ev
                        .data
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("code_error")
                        .to_owned();
                    summary.ok = false;
                    summary.error = Some(StreamErrorSummary { code, message: msg });
                }

                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(ev.seq, ev.event, ev.data);
                        if let Err(err) = write_json_line(out, &nd) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if let Err(err) =
                            write_human_code_event(out, &ev, caps, &mut human_inline_open)
                        {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            SupervisedUpdate::Gap {
                expected_after,
                received_seq,
                missing_count,
                reason,
            } => {
                summary.gap_count += 1;
                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(
                            received_seq,
                            "gap",
                            json!({
                                "expected_after": expected_after,
                                "received_seq": received_seq,
                                "missing_count": missing_count,
                                "reason": reason,
                            }),
                        );
                        if let Err(err) = write_json_line(out, &nd) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if human_inline_open {
                            let _ = writeln!(out);
                            human_inline_open = false;
                        }
                        let line = format!(
                            "{} {}\n",
                            paint("[gap]", caps.color, |s| s.yellow().bold()),
                            sanitize_terminal_text(&reason)
                        );
                        if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            SupervisedUpdate::InstanceReset {
                previous_instance_id,
                current_instance_id,
                previous_last_seq,
            } => match mode {
                OutputMode::Ndjson => {
                    let nd = NdjsonEvent::new(
                        None,
                        "instance_reset",
                        json!({
                            "previous_instance_id": previous_instance_id,
                            "current_instance_id": current_instance_id,
                            "previous_last_seq": previous_last_seq,
                        }),
                    );
                    if let Err(err) = write_json_line(out, &nd) {
                        let _ = cancel_tx.send(true);
                        return handle_write_err(mode, err);
                    }
                }
                OutputMode::Human => {
                    if human_inline_open {
                        let _ = writeln!(out);
                        human_inline_open = false;
                    }
                    let line = format!(
                        "{} instance {} -> {} (reset from seq {})\n",
                        paint("[reset]", caps.color, |s| s.yellow()),
                        sanitize_terminal_text(&previous_instance_id),
                        sanitize_terminal_text(&current_instance_id),
                        previous_last_seq
                    );
                    if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                        let _ = cancel_tx.send(true);
                        return handle_write_err(mode, err);
                    }
                }
                OutputMode::Json => {}
            },
            SupervisedUpdate::Snapshot(val) => match mode {
                OutputMode::Ndjson => {
                    let nd = NdjsonEvent::new(None, "snapshot", val);
                    if let Err(err) = write_json_line(out, &nd) {
                        let _ = cancel_tx.send(true);
                        return handle_write_err(mode, err);
                    }
                }
                OutputMode::Human => {
                    if human_inline_open {
                        let _ = writeln!(out);
                        human_inline_open = false;
                    }
                    let line = format!(
                        "{} {}\n",
                        paint("[snapshot]", caps.color, |s| s.cyan()),
                        sanitize_terminal_text(&val.to_string())
                    );
                    if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                        let _ = cancel_tx.send(true);
                        return handle_write_err(mode, err);
                    }
                }
                OutputMode::Json => {}
            },
            SupervisedUpdate::Reconnecting {
                attempt,
                delay,
                reason,
            } => {
                summary.reconnect_count += 1;
                let delay_ms = delay.as_millis() as u64;
                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(
                            None,
                            "reconnecting",
                            json!({
                                "attempt": attempt,
                                "delay_ms": delay_ms,
                                "reason": reason,
                            }),
                        );
                        if let Err(err) = write_json_line(out, &nd) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if human_inline_open {
                            let _ = writeln!(out);
                            human_inline_open = false;
                        }
                        let line = format!(
                            "{} attempt {} in {}ms: {}\n",
                            paint("[reconnecting]", caps.color, |s| s.yellow()),
                            attempt,
                            delay_ms,
                            sanitize_terminal_text(&reason)
                        );
                        if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            SupervisedUpdate::Error { code, message } => {
                summary.ok = false;
                summary.error = Some(StreamErrorSummary {
                    code: code.clone(),
                    message: message.clone(),
                });
                match mode {
                    OutputMode::Ndjson => {
                        let nd = NdjsonEvent::new(
                            None,
                            "error",
                            json!({ "code": code, "message": message }),
                        );
                        if let Err(err) = write_json_line(out, &nd) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Human => {
                        if human_inline_open {
                            let _ = writeln!(out);
                            human_inline_open = false;
                        }
                        let line = format!(
                            "{} {}: {}\n",
                            paint("[error]", caps.color, |s| s.red().bold()),
                            sanitize_terminal_text(&code),
                            sanitize_terminal_text(&message)
                        );
                        if let Err(err) = write!(out, "{line}").and_then(|()| out.flush()) {
                            let _ = cancel_tx.send(true);
                            return handle_write_err(mode, err);
                        }
                    }
                    OutputMode::Json => {}
                }
            }
            SupervisedUpdate::Closed => break,
        }
    }

    let _ = task.await;

    match mode {
        OutputMode::Json => {
            if let Err(err) = write_json_line(out, &summary) {
                return handle_write_err(mode, err);
            }
        }
        OutputMode::Human => {
            if human_inline_open {
                if let Err(err) = writeln!(out).and_then(|()| out.flush()) {
                    return handle_write_err(mode, err);
                }
            }
        }
        OutputMode::Ndjson => {}
    }

    if summary.ok {
        CliExit::Ok
    } else {
        CliExit::Failed
    }
}

fn write_human_code_event<W: Write>(
    out: &mut W,
    ev: &CodeStreamEvent,
    caps: &TerminalCapabilities,
    inline_open: &mut bool,
) -> io::Result<()> {
    if is_text_delta_event(&ev.event) {
        if let Some(txt) = extract_event_text(ev) {
            write!(out, "{}", sanitize_multiline_text(&txt))?;
            *inline_open = true;
            return out.flush();
        }
    }

    if *inline_open {
        writeln!(out)?;
        *inline_open = false;
    }

    let seq_prefix = ev
        .seq
        .map(|s| format!("#{s} "))
        .unwrap_or_default();
    let event_name = sanitize_terminal_text(&ev.event);
    let detail = extract_event_text(ev)
        .map(|s| sanitize_terminal_text(&s))
        .unwrap_or_else(|| sanitize_terminal_text(&ev.data.to_string()));
    let tag_style: fn(Style) -> Style = if is_error_event(&ev.event) {
        |s| s.red().bold()
    } else if is_terminal_event(&ev.event) {
        |s| s.green().bold()
    } else {
        |s| s.dim()
    };
    if detail.is_empty() {
        writeln!(out, "{}{}", seq_prefix, paint(&event_name, caps.color, tag_style))?;
    } else {
        writeln!(
            out,
            "{}{}: {}",
            seq_prefix,
            paint(&event_name, caps.color, tag_style),
            detail
        )?;
    }
    out.flush()
}

/// Entrypoint for `sovereign code`.
pub async fn run_code_cli(cfg: &SovereignConfig, args: CodeCliArgs) -> ExitCode {
    if args.json && args.ndjson {
        emit_error(
            OutputMode::Json,
            "conflicting_flags",
            "--json and --ndjson cannot be combined",
            None,
        );
        return CliExit::Usage.to_exit_code();
    }
    let mode = resolve_output_mode(args.json, args.ndjson);
    let caps = resolve_capabilities(args.no_color, args.ascii);
    let conn_opts = ConnectionOptions {
        url: args.url.clone(),
        token: args.token.clone(),
        port: args.port,
        connect_only: args.connect_only,
    };

    let connected = match connect_or_start(cfg, &conn_opts).await {
        Ok(c) => c,
        Err(err) => {
            let (code, exit) = match err {
                SovereignError::InvalidInput(_) => ("invalid_input", CliExit::Usage),
                SovereignError::Unavailable(_) => ("daemon_unavailable", CliExit::Usage),
                _ => ("connect_failed", CliExit::Failed),
            };
            emit_error(mode, code, &err.to_string(), None);
            return exit.to_exit_code();
        }
    };

    let mut stdout = io::stdout();
    let exit = execute_code_command(&connected.client, &args, &caps, &mut stdout).await;
    drop(connected);
    exit.to_exit_code()
}
