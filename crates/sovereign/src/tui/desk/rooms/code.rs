//! Code room (Order 06): file tree, syntax-highlighted reader, diff preview,
//! streaming conversation, future-tense approval cards, external editor helper,
//! and embedded `vt100` terminal area.

#[path = "../pty.rs"]
pub mod pty;

use super::super::canvas::{Canvas, Ink, Rgb};
use super::super::chrome;
use super::super::kit;
use super::super::msg::{self, Key, Tone};
use super::super::net::Ctx;
use super::super::state::DeskState;
use super::super::text;
use super::pane;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::daemon_client::code::{
    CodeConfigInfo, CodeFileReadResult, CodeFilesResponse, CodeMessageRequest, CodeSearchMatch,
    CodeSessionInfo, CodeStreamEvent, CodeStreamUpdate, CreatePtyRequest,
};
use crate::daemon_client::reconnect::{ReconnectPolicy, SupervisedUpdate};
use crate::daemon_client::ApiError;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::sync::{mpsc, watch};
use unicode_width::UnicodeWidthChar;

const MAX_TABS: usize = 4;
const MAX_INDEX_FILES: usize = 5000;
const FILES_W: i32 = 26;
const TERM_H: i32 = 10;
const TRUNCATED_MARKER: &str = "...[truncated]";
const TURN_ACTIVE_MSG: &str = "Wait for this to finish, or stop it with ctrl x.";
const TRUNCATED_DIFF_MSG: &str = "The change is longer than this preview.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDiff {
    pub path: String,
    pub is_new_file: bool,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
    pub truncated: bool,
}

/// Parse daemon `args.diff_preview` produced by `code_tools::build_diff_preview`.
pub fn parse_diff_preview(raw: &str) -> ParsedDiff {
    let mut out = ParsedDiff::default();
    let trimmed = if let Some(stripped) = raw.strip_suffix(TRUNCATED_MARKER) {
        out.truncated = true;
        stripped
    } else if raw.contains(TRUNCATED_MARKER) {
        out.truncated = true;
        raw.split(TRUNCATED_MARKER).next().unwrap_or(raw)
    } else {
        raw
    };

    let mut next_old = 1usize;
    let mut next_new = 1usize;
    let mut in_body = false;

    for raw_line in trimmed.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if !in_body {
            if let Some(rest) = line.strip_prefix("--- ") {
                if out.path.is_empty() {
                    out.path = sanitize_terminal_text(rest.trim());
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("+++ ") {
                if let Some(p) = rest.strip_suffix(" (new file)") {
                    out.path = sanitize_terminal_text(p.trim());
                    out.is_new_file = true;
                    next_new = 1;
                } else if let Some(idx) = rest.rfind(" (lines ") {
                    out.path = sanitize_terminal_text(rest[..idx].trim());
                    let range_s = rest[idx + 8..].trim_end_matches(')');
                    if let Some((a_s, b_s)) = range_s.split_once("..") {
                        let a = a_s.trim().parse::<usize>().ok();
                        let b = b_s.trim().parse::<usize>().ok();
                        out.start_line = a;
                        out.end_line = b;
                        if let Some(start) = a {
                            next_old = start;
                            next_new = start;
                        }
                    }
                } else {
                    out.path = sanitize_terminal_text(rest.trim());
                }
                in_body = true;
                continue;
            }
            if line.is_empty() {
                continue;
            }
            in_body = true;
        }

        if line.is_empty() && !out.truncated {
            continue;
        }
        if let Some(content) = line.strip_prefix("- ") {
            out.lines.push(DiffLine {
                kind: DiffLineKind::Old,
                old_line: Some(next_old),
                new_line: None,
                text: sanitize_terminal_text(content),
            });
            next_old += 1;
            out.removed += 1;
        } else if let Some(content) = line.strip_prefix("+ ") {
            out.lines.push(DiffLine {
                kind: DiffLineKind::New,
                old_line: None,
                new_line: Some(next_new),
                text: sanitize_terminal_text(content),
            });
            next_new += 1;
            out.added += 1;
        } else if let Some(content) = line.strip_prefix('-') {
            out.lines.push(DiffLine {
                kind: DiffLineKind::Old,
                old_line: Some(next_old),
                new_line: None,
                text: sanitize_terminal_text(content),
            });
            next_old += 1;
            out.removed += 1;
        } else if let Some(content) = line.strip_prefix('+') {
            out.lines.push(DiffLine {
                kind: DiffLineKind::New,
                old_line: None,
                new_line: Some(next_new),
                text: sanitize_terminal_text(content),
            });
            next_new += 1;
            out.added += 1;
        } else {
            out.lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(next_old),
                new_line: Some(next_new),
                text: sanitize_terminal_text(line),
            });
            next_old += 1;
            next_new += 1;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Edit,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub approval_id: String,
    pub kind: CardKind,
    pub path: Option<String>,
    pub command: Option<String>,
    pub diff: Option<ParsedDiff>,
    pub resolved: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepItem {
    pub call_id: String,
    pub tool: String,
    pub label: String,
    pub ok: Option<bool>,
    pub right: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvItem {
    User(String),
    Assistant(String),
    Step(StepItem),
    ApprovalResolved { allowed: bool },
    Error(String),
    Status(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupedItem<'a> {
    Single(&'a ConvItem),
    ReadGroup { count: usize, ok: Option<bool> },
}

/// Group 3 or more consecutive `code_read` steps into `Read {n} files`.
pub fn group_conv_items(items: &[ConvItem]) -> Vec<GroupedItem<'_>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < items.len() {
        if let ConvItem::Step(ref st) = items[i] {
            if st.tool == "code_read" {
                let start = i;
                let mut all_ok = true;
                let mut any_pending = false;
                while i < items.len() {
                    if let ConvItem::Step(ref s2) = items[i] {
                        if s2.tool == "code_read" {
                            match s2.ok {
                                Some(true) => {}
                                Some(false) => all_ok = false,
                                None => any_pending = true,
                            }
                            i += 1;
                            continue;
                        }
                    }
                    break;
                }
                let count = i - start;
                if count >= 3 {
                    let ok = if any_pending { None } else { Some(all_ok) };
                    out.push(GroupedItem::ReadGroup { count, ok });
                } else {
                    for item in &items[start..i] {
                        out.push(GroupedItem::Single(item));
                    }
                }
                continue;
            }
        }
        out.push(GroupedItem::Single(&items[i]));
        i += 1;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFile {
    pub path: String,
    pub content: String,
    pub lines: Vec<String>,
    pub sha256: String,
    pub size: usize,
    pub error: Option<String>,
}

impl OpenFile {
    pub fn from_read(res: CodeFileReadResult) -> Self {
        let path = sanitize_terminal_text(&res.path);
        let content = sanitize_multiline_text(&res.content);
        let lines = content.split('\n').map(str::to_owned).collect();
        Self {
            path,
            content,
            lines,
            sha256: sanitize_terminal_text(&res.sha256),
            size: res.size,
            error: None,
        }
    }

    pub fn from_error(path: String, err: String) -> Self {
        Self {
            path: sanitize_terminal_text(&path),
            content: String::new(),
            lines: Vec::new(),
            sha256: String::new(),
            size: 0,
            error: Some(sanitize_terminal_text(&err)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub expanded: bool,
    pub mark: Option<char>,
}

#[derive(Debug, Default)]
pub struct State {
    pub enabled: Option<bool>,
    pub config_loaded: bool,
    pub repo_root: String,
    pub session_id: Option<String>,
    pub git_branch: Option<String>,
    pub active_turn: bool,
    pub streaming_active: bool,
    pub stream_seq: i64,
    pub seen_seqs: HashSet<i64>,
    pub stream_delta_buf: String,
    pub tree: Vec<FileEntry>,
    pub tree_truncated: bool,
    pub files_index: Vec<String>,
    pub files_index_loaded: bool,
    pub search_hits: Vec<CodeSearchMatch>,
    pub open_tabs: Vec<OpenFile>,
    pub active_tab: usize,
    pub editor_scroll: i32,
    pub edited_files: HashMap<String, bool>,
    pub conv: Vec<ConvItem>,
    pub conv_scroll: i32,
    pub diff_scroll: i32,
    pub waiting_approvals: Vec<PendingApproval>,
    pub last_user_prompt: Option<String>,
    pub last_build_output: Option<String>,
    pub pty: pty::PtyState,
    pub pointer_over_editor: bool,
    pub editor_rect: (i32, i32, i32, i32),
    pub diff_row_anchors: Vec<i32>,
    pub status_note: Option<String>,
    pub pending_run_cmd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    OpenFile(String),
    ToggleDir(String),
    SelectTab(usize),
    FocusEditor,
    FocusPty,
}

#[derive(Debug, Clone)]
pub enum Fx {
    Init,
    CreateSession,
    LoadFiles {
        session_id: String,
        path: Option<String>,
    },
    IndexFiles {
        session_id: String,
    },
    SearchCode {
        session_id: String,
        query: String,
    },
    FetchFile {
        session_id: String,
        path: String,
    },
    SendMessage {
        session_id: String,
        prompt: String,
        model_id: Option<String>,
    },
    SubscribeEvents {
        session_id: String,
        after: i64,
    },
    CancelTurn {
        session_id: String,
    },
    CreatePty {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    PtyInput {
        session_id: String,
        pty_id: String,
        data: String,
    },
    PtyResize {
        session_id: String,
        pty_id: String,
        cols: u16,
        rows: u16,
    },
    ClosePty {
        session_id: String,
        pty_id: String,
    },
    OpenEditor {
        repo_root: String,
        path: String,
        line: usize,
    },
}

#[derive(Debug, Clone)]
pub enum Msg {
    Config(Option<CodeConfigInfo>),
    ConfigErr(String),
    Session(CodeSessionInfo),
    Files {
        path: Option<String>,
        resp: CodeFilesResponse,
    },
    FilesIndexed(Vec<String>),
    SearchResults(Vec<CodeSearchMatch>),
    FileLoaded {
        path: String,
        result: Result<CodeFileReadResult, String>,
    },
    StreamEvent(CodeStreamEvent),
    StreamGap(String),
    StreamError {
        code: String,
        message: String,
    },
    StreamEnded,
    TurnActiveRejected(String),
    Cancelled,
    PtyCreated {
        pty_id: String,
        cols: u16,
        rows: u16,
    },
    PtyUnsupported,
    PtyError(String),
    EditorClosed {
        path: String,
        err: Option<String>,
    },
}

/// Format a step line from a `code.tool.call` event per `06-code.md` §5.
pub fn format_step_label(tool: &str, args: &Value) -> String {
    match tool {
        "code_read" => {
            let p = args
                .get("path")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_default();
            if p.is_empty() {
                "Read a file".to_owned()
            } else {
                format!("Read {p}")
            }
        }
        "code_list" => {
            let p = args
                .get("path")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_else(|| ".".to_owned());
            if p.is_empty() || p == "." {
                "Looked through the folder".to_owned()
            } else {
                format!("Looked through {p}")
            }
        }
        "code_search" => "Searched the files".to_owned(),
        "code_edit" => {
            let p = args
                .get("path")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_default();
            let create = args.get("create").and_then(Value::as_bool).unwrap_or(false);
            if create {
                format!("Created {p}")
            } else {
                format!("Changed {p}")
            }
        }
        "code_run" => {
            let cmd = args
                .get("argv")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(sanitize_terminal_text)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if cmd.is_empty() {
                "Ran a command".to_owned()
            } else {
                format!("Ran {cmd}")
            }
        }
        _ => "Used a tool".to_owned(),
    }
}

/// Convert `get_code_file` daemon errors into plain sentences.
pub fn plain_file_error(err: &ApiError) -> String {
    let lower = err.message.to_ascii_lowercase();
    if err.status == 413
        || lower.contains("too large")
        || lower.contains("2 mb")
        || lower.contains("2mb")
        || lower.contains("exceeds")
    {
        return "This file is too large to show here.".to_owned();
    }
    if err.status == 415
        || lower.contains("binary")
        || lower.contains("not text")
        || lower.contains("utf-8")
        || lower.contains("invalid utf")
    {
        return "This is not a text file.".to_owned();
    }
    sanitize_terminal_text(&err.message)
}

/// Split an editor command string on spaces while honoring single and double quotes.
pub fn split_editor_command(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut token_started = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                token_started = true;
            }
            '"' => {
                in_double = true;
                token_started = true;
            }
            c if c.is_whitespace() => {
                if token_started {
                    parts.push(std::mem::take(&mut cur));
                    token_started = false;
                }
            }
            _ => {
                cur.push(ch);
                token_started = true;
            }
        }
    }
    if token_started {
        parts.push(cur);
    }
    parts
}

pub fn resolve_editor_spec(visual: Option<&str>, editor: Option<&str>) -> String {
    if let Some(v) = visual.map(str::trim).filter(|s| !s.is_empty()) {
        return v.to_owned();
    }
    if let Some(e) = editor.map(str::trim).filter(|s| !s.is_empty()) {
        return e.to_owned();
    }
    if cfg!(windows) {
        "notepad".to_owned()
    } else {
        "nano".to_owned()
    }
}

/// Verify `candidate` sits inside `repo_root` without escaping via `..` or symlinks.
pub fn is_path_inside_repo(repo_root: &Path, candidate: &Path) -> bool {
    let Ok(canon_root) = std::fs::canonicalize(repo_root) else {
        return false;
    };
    let Ok(canon_file) = std::fs::canonicalize(candidate) else {
        return false;
    };
    canon_file.starts_with(&canon_root)
}

/// Build a direct `std::process::Command` for the editor (never through a shell).
/// The target path is always passed as one single argument.
pub fn build_editor_command(spec: &str, file_path: &Path, line: usize) -> Option<Command> {
    let parts = split_editor_command(spec);
    let prog = parts.first()?;
    let mut cmd = Command::new(prog);
    for arg in &parts[1..] {
        cmd.arg(arg);
    }
    let name = Path::new(prog)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(prog)
        .to_ascii_lowercase();
    if line > 0
        && matches!(
            name.as_str(),
            "vi" | "vim" | "nvim" | "nano" | "emacs" | "less" | "hx"
        )
    {
        cmd.arg(format!("+{line}"));
    }
    cmd.arg(file_path);
    Some(cmd)
}

/// Sort entries: folders first, then files, case-insensitive by name.
fn sort_file_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
}

fn folder_display_name(repo_root: &str) -> String {
    let norm = repo_root.replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

fn expand_tabs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut col = 0usize;
    for ch in s.chars() {
        if ch == '\t' {
            let spaces = 4 - (col % 4);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
    }
    out
}

const RUST_KEYWORDS: &[&str] = &[
    "pub", "fn", "let", "mut", "for", "in", "if", "else", "break", "continue", "return", "impl",
    "use", "struct", "enum", "trait", "match", "where", "async", "await", "const", "static", "mod",
    "ref", "move", "loop", "while", "as", "type", "true", "false",
];

const RUST_TYPES: &[&str] = &[
    "usize", "isize", "str", "u8", "u16", "u32", "u64", "u128", "i8", "i16", "i32", "i64", "i128",
    "f32", "f64", "bool", "char",
];

/// Syntax-highlighted source line ported from `prototype/app.mjs::codeLine`.
pub fn code_line(c: &mut Canvas<msg::Act>, x: i32, y: i32, w: i32, raw: &str, ext: &str, bg: Rgb) {
    if w <= 0 {
        return;
    }
    let tones = c.tones;
    let s = expand_tabs(&sanitize_terminal_text(raw));
    let is_rust = ext.eq_ignore_ascii_case("rs");
    let hash_comment = matches!(
        ext.to_ascii_lowercase().as_str(),
        "py" | "sh" | "toml" | "yml" | "yaml"
    );
    let html_comment = matches!(ext.to_ascii_lowercase().as_str(), "html" | "xml" | "md");
    let kw_col = if tones.light {
        Rgb::from_hex(0x6a3fb5)
    } else {
        Rgb::from_hex(0xb79cf5)
    };

    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    let mut col = 0i32;

    let emit = |c: &mut Canvas<msg::Act>, col: &mut i32, ch: char, fg: Rgb, italic: bool| {
        if *col >= w {
            return;
        }
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0) as i32;
        if *col + cw > w {
            *col = w;
            return;
        }
        let mut buf = [0u8; 4];
        let part = ch.encode_utf8(&mut buf);
        c.put(
            x + *col,
            y,
            part,
            fg,
            Ink {
                bg: Some(bg),
                italic,
                ..Ink::default()
            },
        );
        *col += cw;
    };

    while i < chars.len() && col < w {
        let ch = chars[i];
        // Comments.
        if (!hash_comment && !html_comment && ch == '/' && chars.get(i + 1) == Some(&'/'))
            || (hash_comment && ch == '#')
        {
            while i < chars.len() {
                emit(c, &mut col, chars[i], tones.muted, true);
                i += 1;
            }
            break;
        }
        if !hash_comment && !html_comment && ch == '/' && chars.get(i + 1) == Some(&'*') {
            emit(c, &mut col, chars[i], tones.muted, true);
            emit(c, &mut col, chars[i + 1], tones.muted, true);
            i += 2;
            while i < chars.len() {
                let c0 = chars[i];
                emit(c, &mut col, c0, tones.muted, true);
                i += 1;
                if c0 == '*' && chars.get(i) == Some(&'/') {
                    emit(c, &mut col, '/', tones.muted, true);
                    i += 1;
                    break;
                }
            }
            continue;
        }
        if html_comment
            && ch == '<'
            && chars.get(i + 1) == Some(&'!')
            && chars.get(i + 2) == Some(&'-')
            && chars.get(i + 3) == Some(&'-')
        {
            while i < chars.len() {
                let c0 = chars[i];
                emit(c, &mut col, c0, tones.muted, true);
                i += 1;
                if c0 == '-' && chars.get(i) == Some(&'-') && chars.get(i + 1) == Some(&'>') {
                    emit(c, &mut col, '-', tones.muted, true);
                    emit(c, &mut col, '>', tones.muted, true);
                    i += 2;
                    break;
                }
            }
            continue;
        }
        // Strings.
        if ch == '"' || (hash_comment && ch == '\'') {
            let quote = ch;
            emit(c, &mut col, ch, tones.ok, false);
            i += 1;
            while i < chars.len() {
                let c0 = chars[i];
                emit(c, &mut col, c0, tones.ok, false);
                i += 1;
                if c0 == '\\' && i < chars.len() {
                    emit(c, &mut col, chars[i], tones.ok, false);
                    i += 1;
                    continue;
                }
                if c0 == quote {
                    break;
                }
            }
            continue;
        }
        // Numbers.
        if ch.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                emit(c, &mut col, chars[i], tones.info, false);
                i += 1;
            }
            continue;
        }
        // Identifiers / keywords / types / function calls.
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let fg = if is_rust && RUST_KEYWORDS.contains(&word.as_str()) {
                kw_col
            } else if is_rust
                && (word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    || RUST_TYPES.contains(&word.as_str()))
            {
                tones.warn
            } else if is_rust && chars.get(i) == Some(&'(') {
                tones.accent_text
            } else {
                tones.text2
            };
            for wc in chars[start..i].iter().copied() {
                emit(c, &mut col, wc, fg, false);
            }
            continue;
        }
        emit(c, &mut col, ch, tones.text2, false);
        i += 1;
    }
}

fn file_ext(path: &str) -> &str {
    path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    if !s.code.config_loaded {
        return vec![msg::Fx::Code(Fx::Init)];
    }
    let mut fx = Vec::new();
    if let Some(ref sid) = s.code.session_id {
        if !s.code.files_index_loaded {
            fx.push(msg::Fx::Code(Fx::IndexFiles {
                session_id: sid.clone(),
            }));
        }
        if !s.code.streaming_active && s.code.active_turn {
            fx.push(msg::Fx::Code(Fx::SubscribeEvents {
                session_id: sid.clone(),
                after: s.code.stream_seq,
            }));
        }
    }
    fx
}

fn normalize_rel_path(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    let mut s = slash.trim();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.to_owned()
}

/// Compute layout and fitted inner `(cols, rows)` for the embedded PTY.
/// `pty.rs` reserves 3 columns for border/padding (`draw_cols = w - 3`)
/// and 2 rows for divider + header (`body_y = y + 2`).
pub fn pty_layout(
    w: i32,
    h: i32,
    details: bool,
    open_overlay: bool,
) -> (bool, bool, i32, i32, i32, u16, u16) {
    let lw = if details && w >= 124 { FILES_W } else { 0 };
    let aw = if w >= 96 {
        54.min((w as f64 * 0.36).floor() as i32)
    } else {
        w
    };
    let ex = lw + i32::from(lw > 0);
    let ew = w - ex - aw;
    let show_term_inline = ew > 20 && h >= 24;
    let show_term_overlay = open_overlay && !show_term_inline;
    let term_h = if show_term_inline {
        if h >= 34 {
            TERM_H
        } else {
            7
        }
    } else {
        0
    };
    let (pw, ph) = if show_term_overlay && ew > 20 {
        (ew, (h - 2).max(0))
    } else if show_term_overlay {
        (w, (h - 2).max(0))
    } else if show_term_inline {
        (ew, term_h)
    } else if ew > 20 {
        (ew, (h - 2).max(0))
    } else {
        (w, (h - 2).max(0))
    };
    let cols = (pw - 3).max(1) as u16;
    let rows = (ph - if ph >= 2 { 2 } else { 1 }).max(1) as u16;
    (
        show_term_inline,
        show_term_overlay,
        ex,
        ew,
        term_h,
        cols,
        rows,
    )
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    let (_, _, _, _, _, cols, rows) =
        pty_layout(s.size.0, s.size.1, s.details, s.code.pty.open_overlay);
    if let (Some(sid), Some(pty_id)) = (s.code.session_id.clone(), s.code.pty.pty_id.clone()) {
        if s.code.pty.should_send_resize(rows, cols, s.now) {
            return vec![msg::Fx::Code(Fx::PtyResize {
                session_id: sid,
                pty_id,
                cols,
                rows,
            })];
        }
    }
    Vec::new()
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    // F6 toggles terminal focus and opens the PTY lazily.
    if *k == Key::F(6) {
        let (inline_now, _, _, _, _, _, _) = pty_layout(s.size.0, s.size.1, s.details, false);
        if s.code.pty.focused {
            s.code.pty.focused = false;
            if !inline_now {
                s.code.pty.open_overlay = false;
            }
            return Some(Vec::new());
        }
        s.code.pty.focused = true;
        s.code.pty.open_overlay = !inline_now;
        let (_, _, _, _, _, cols, rows) =
            pty_layout(s.size.0, s.size.1, s.details, s.code.pty.open_overlay);
        if let Some(ref sid) = s.code.session_id {
            if let Some(pty_id) = s.code.pty.pty_id.clone() {
                if s.code.pty.should_send_resize(rows, cols, s.now) {
                    return Some(vec![msg::Fx::Code(Fx::PtyResize {
                        session_id: sid.clone(),
                        pty_id,
                        cols,
                        rows,
                    })]);
                }
            } else {
                s.code.pty.resize(rows, cols);
                return Some(vec![msg::Fx::Code(Fx::CreatePty {
                    session_id: sid.clone(),
                    cols,
                    rows,
                })]);
            }
        }
        return Some(Vec::new());
    }

    // When terminal has keyboard focus, ALL keys except F6 go to the PTY program.
    if s.code.pty.focused {
        let app_cursor = s.code.pty.application_cursor();
        if let Some(bytes) = pty::key_to_bytes(k, app_cursor) {
            if let (Some(ref sid), Some(ref pty_id)) = (&s.code.session_id, &s.code.pty.pty_id) {
                let data = String::from_utf8_lossy(&bytes).into_owned();
                return Some(vec![msg::Fx::Code(Fx::PtyInput {
                    session_id: sid.clone(),
                    pty_id: pty_id.clone(),
                    data,
                })]);
            }
        }
        return Some(Vec::new());
    }

    match k {
        Key::Ctrl('x') => {
            if let Some(ref sid) = s.code.session_id {
                return Some(vec![msg::Fx::Code(Fx::CancelTurn {
                    session_id: sid.clone(),
                })]);
            }
            Some(Vec::new())
        }
        Key::Ctrl('e') => {
            if !s.data.local {
                s.say("External editor works only on this computer.", Tone::Warn);
                return Some(Vec::new());
            }
            if let Some(file) = s.code.open_tabs.get(s.code.active_tab) {
                let line = (s.code.editor_scroll.max(0) as usize) + 1;
                return Some(vec![msg::Fx::Code(Fx::OpenEditor {
                    repo_root: s.code.repo_root.clone(),
                    path: file.path.clone(),
                    line,
                })]);
            }
            s.say("Open a file first with ctrl p.", Tone::Info);
            Some(Vec::new())
        }
        Key::AltUp | Key::Alt('u') => {
            jump_change(s, -1);
            Some(Vec::new())
        }
        Key::AltDown => {
            jump_change(s, 1);
            Some(Vec::new())
        }
        Key::PgUp if s.text.is_empty() || s.code.pointer_over_editor => {
            if s.size.0 < 96 && !s.code.waiting_approvals.is_empty() {
                s.code.diff_scroll = s.code.diff_scroll.saturating_sub(8);
            } else {
                s.code.editor_scroll = s.code.editor_scroll.saturating_sub(12);
            }
            Some(Vec::new())
        }
        Key::PgDn if s.text.is_empty() || s.code.pointer_over_editor => {
            if s.size.0 < 96 && !s.code.waiting_approvals.is_empty() {
                s.code.diff_scroll = s.code.diff_scroll.saturating_add(8);
            } else {
                s.code.editor_scroll = s.code.editor_scroll.saturating_add(12);
            }
            Some(Vec::new())
        }
        _ => None,
    }
}

/// Forward bracketed/raw paste to the PTY when terminal focus (`F6`) is active.
pub fn paste(s: &mut DeskState, raw: &str) -> Vec<msg::Fx> {
    if !s.code.pty.focused {
        return Vec::new();
    }
    let encoded = pty::encode_paste(raw, s.code.pty.bracketed_paste());
    if let (Some(ref sid), Some(ref pty_id)) = (&s.code.session_id, &s.code.pty.pty_id) {
        return vec![msg::Fx::Code(Fx::PtyInput {
            session_id: sid.clone(),
            pty_id: pty_id.clone(),
            data: encoded,
        })];
    }
    Vec::new()
}

fn jump_change(s: &mut DeskState, dir: isize) {
    if s.code.diff_row_anchors.is_empty() {
        return;
    }
    let cur = s.code.editor_scroll;
    let target = if dir > 0 {
        s.code
            .diff_row_anchors
            .iter()
            .copied()
            .find(|&r| r > cur)
            .or_else(|| s.code.diff_row_anchors.first().copied())
    } else {
        s.code
            .diff_row_anchors
            .iter()
            .rev()
            .copied()
            .find(|&r| r < cur)
            .or_else(|| s.code.diff_row_anchors.last().copied())
    };
    if let Some(row) = target {
        s.code.editor_scroll = row.max(0);
    }
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::OpenFile(path) => {
            s.code.pty.focused = false;
            if let Some(idx) = s.code.open_tabs.iter().position(|f| f.path == path) {
                s.code.active_tab = idx;
                s.code.editor_scroll = 0;
                return Vec::new();
            }
            if let Some(ref sid) = s.code.session_id {
                return vec![msg::Fx::Code(Fx::FetchFile {
                    session_id: sid.clone(),
                    path,
                })];
            }
            Vec::new()
        }
        Act::ToggleDir(path) => {
            if let Some(entry) = s.code.tree.iter_mut().find(|e| e.path == path && e.is_dir) {
                entry.expanded = !entry.expanded;
                if entry.expanded {
                    if let Some(ref sid) = s.code.session_id {
                        return vec![msg::Fx::Code(Fx::LoadFiles {
                            session_id: sid.clone(),
                            path: Some(path),
                        })];
                    }
                }
            }
            Vec::new()
        }
        Act::SelectTab(idx) => {
            if idx < s.code.open_tabs.len() {
                s.code.active_tab = idx;
                s.code.editor_scroll = 0;
            }
            Vec::new()
        }
        Act::FocusEditor => {
            s.code.pty.focused = false;
            Vec::new()
        }
        Act::FocusPty => {
            let (inline_now, _, _, _, _, _, _) = pty_layout(s.size.0, s.size.1, s.details, false);
            s.code.pty.focused = true;
            s.code.pty.open_overlay = !inline_now;
            let (_, _, _, _, _, cols, rows) =
                pty_layout(s.size.0, s.size.1, s.details, s.code.pty.open_overlay);
            if let Some(ref sid) = s.code.session_id {
                if let Some(pty_id) = s.code.pty.pty_id.clone() {
                    if s.code.pty.should_send_resize(rows, cols, s.now) {
                        return vec![msg::Fx::Code(Fx::PtyResize {
                            session_id: sid.clone(),
                            pty_id,
                            cols,
                            rows,
                        })];
                    }
                } else {
                    s.code.pty.resize(rows, cols);
                    return vec![msg::Fx::Code(Fx::CreatePty {
                        session_id: sid.clone(),
                        cols,
                        rows,
                    })];
                }
            }
            Vec::new()
        }
    }
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    if s.code.pointer_over_editor || s.text.is_empty() {
        s.code.editor_scroll = (s.code.editor_scroll + d * 3).max(0);
    } else {
        s.code.conv_scroll = (s.code.conv_scroll - d * 3).max(0);
    }
    Vec::new()
}

pub fn submit(s: &mut DeskState, text_in: String) -> Vec<msg::Fx> {
    let trimmed = text_in.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if s.code.enabled == Some(false) {
        s.say("Code is turned off in sovereign.toml.", Tone::Warn);
        return Vec::new();
    }
    if trimmed == "/new" {
        return vec![msg::Fx::Code(Fx::CreateSession)];
    }
    if let Some(rest) = trimmed.strip_prefix("/run") {
        let cmd = rest.trim();
        if cmd.is_empty() {
            s.say("Write a command after /run.", Tone::Info);
            return Vec::new();
        }
        let (inline_now, _, _, _, _, _, _) = pty_layout(s.size.0, s.size.1, s.details, false);
        s.code.pty.open_overlay = !inline_now;
        let payload = format!("{cmd}\r");
        if let (Some(ref sid), Some(ref pty_id)) = (&s.code.session_id, &s.code.pty.pty_id) {
            return vec![msg::Fx::Code(Fx::PtyInput {
                session_id: sid.clone(),
                pty_id: pty_id.clone(),
                data: payload,
            })];
        }
        s.code.pending_run_cmd = Some(payload);
        if let Some(ref sid) = s.code.session_id {
            let (_, _, _, _, _, cols, rows) =
                pty_layout(s.size.0, s.size.1, s.details, s.code.pty.open_overlay);
            s.code.pty.resize(rows, cols);
            return vec![msg::Fx::Code(Fx::CreatePty {
                session_id: sid.clone(),
                cols,
                rows,
            })];
        }
        return Vec::new();
    }
    let prompt = match trimmed {
        "/explain" => {
            let Some(file) = s.code.open_tabs.get(s.code.active_tab) else {
                s.say("Open a file first with ctrl p.", Tone::Info);
                return Vec::new();
            };
            format!(
                "Explain {}. Start with what it is for, then how it works.",
                file.path
            )
        }
        "/test" => "Run this project's tests and tell me what fails.".to_owned(),
        "/fix" => "Find what is broken in the last test or build output and fix it.".to_owned(),
        other => other.to_owned(),
    };

    let Some(ref sid) = s.code.session_id else {
        s.say("Code session is not ready yet.", Tone::Info);
        return Vec::new();
    };
    if s.code.active_turn {
        s.set_text(text_in);
        s.say(TURN_ACTIVE_MSG, Tone::Warn);
        return Vec::new();
    }

    let safe_prompt = sanitize_multiline_text(&prompt);
    s.code.last_user_prompt = Some(safe_prompt.clone());
    s.code.conv.push(ConvItem::User(safe_prompt.clone()));
    s.code.conv_scroll = 0;
    s.code.active_turn = true;
    s.code.streaming_active = true;
    vec![msg::Fx::Code(Fx::SendMessage {
        session_id: sid.clone(),
        prompt: safe_prompt,
        model_id: s.data.model.clone(),
    })]
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    match m {
        Msg::Config(Some(cfg)) => {
            s.code.config_loaded = true;
            s.code.enabled = Some(cfg.enabled);
            s.code.repo_root = sanitize_terminal_text(&cfg.repo_root);
            if !cfg.enabled {
                return Vec::new();
            }
            if let Some(ref sid) = s.code.session_id {
                return vec![msg::Fx::Code(Fx::LoadFiles {
                    session_id: sid.clone(),
                    path: None,
                })];
            }
            Vec::new()
        }
        Msg::Config(None) => {
            s.code.config_loaded = true;
            s.code.enabled = Some(false);
            Vec::new()
        }
        Msg::ConfigErr(err) => {
            s.code.config_loaded = true;
            s.code.status_note = Some(sanitize_terminal_text(&err));
            Vec::new()
        }
        Msg::Session(info) => {
            let sid = sanitize_terminal_text(&info.session_id);
            let old_sid = s.code.session_id.clone();
            let old_pty_id = s.code.pty.pty_id.clone();
            let is_new = old_sid.as_deref() != Some(sid.as_str());
            s.code.session_id = Some(sid.clone());
            s.code.repo_root = sanitize_terminal_text(&info.repo_root);
            s.code.git_branch = info.git_branch.as_deref().map(sanitize_terminal_text);
            let mut fx = Vec::new();
            if is_new {
                if let (Some(prev_sid), Some(prev_pty)) = (old_sid, old_pty_id) {
                    fx.push(msg::Fx::Code(Fx::ClosePty {
                        session_id: prev_sid,
                        pty_id: prev_pty,
                    }));
                }
                s.code.tree.clear();
                s.code.tree_truncated = false;
                s.code.files_index.clear();
                s.code.files_index_loaded = false;
                s.code.search_hits.clear();
                s.code.open_tabs.clear();
                s.code.active_tab = 0;
                s.code.editor_scroll = 0;
                s.code.conv.clear();
                s.code.conv_scroll = 0;
                s.code.diff_scroll = 0;
                s.code.waiting_approvals.clear();
                s.code.edited_files.clear();
                s.code.stream_seq = 0;
                s.code.seen_seqs.clear();
                s.code.stream_delta_buf.clear();
                s.code.last_user_prompt = None;
                s.code.last_build_output = None;
                s.code.pending_run_cmd = None;
                s.code.status_note = None;
                s.code.active_turn = false;
                s.code.streaming_active = false;
                s.code.pty = pty::PtyState::default();
            }
            fx.push(msg::Fx::Code(Fx::LoadFiles {
                session_id: sid.clone(),
                path: None,
            }));
            fx.push(msg::Fx::Code(Fx::IndexFiles {
                session_id: sid.clone(),
            }));
            if let Some(pinned) = info.pinned_file.filter(|p| !p.trim().is_empty()) {
                fx.push(msg::Fx::Code(Fx::FetchFile {
                    session_id: sid,
                    path: sanitize_terminal_text(&pinned),
                }));
            }
            fx
        }
        Msg::Files { path, resp } => {
            let depth = path
                .as_deref()
                .map(|p| p.matches('/').count() + 1)
                .unwrap_or(0);
            let raw_list = if !resp.entries.is_empty() {
                &resp.entries
            } else {
                &resp.files
            };
            let mut new_entries = Vec::with_capacity(raw_list.len());
            for item in raw_list {
                let clean = sanitize_terminal_text(item);
                let is_dir = clean.ends_with('/');
                let rel = match path.as_deref() {
                    Some(parent) if !parent.is_empty() && !clean.starts_with(parent) => {
                        format!(
                            "{}/{}",
                            parent.trim_end_matches('/'),
                            clean.trim_start_matches('/')
                        )
                    }
                    _ => clean.clone(),
                };
                let name = clean
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(&clean);
                let display = if is_dir {
                    format!("{name}/")
                } else {
                    name.to_owned()
                };
                let mark = s
                    .code
                    .edited_files
                    .get(rel.trim_end_matches('/'))
                    .map(|&c| if c { 'A' } else { 'M' });
                new_entries.push(FileEntry {
                    path: rel.trim_end_matches('/').to_owned(),
                    name: display,
                    is_dir,
                    depth,
                    expanded: false,
                    mark,
                });
            }
            sort_file_entries(&mut new_entries);
            if path.is_none() {
                s.code.tree = new_entries;
                s.code.tree_truncated = resp.truncated;
            } else if let Some(parent_path) = path {
                let pclean = parent_path.trim_end_matches('/');
                if let Some(pos) = s.code.tree.iter().position(|e| e.path == pclean) {
                    let remove_end = s.code.tree[pos + 1..]
                        .iter()
                        .position(|e| e.depth <= s.code.tree[pos].depth)
                        .map(|off| pos + 1 + off)
                        .unwrap_or(s.code.tree.len());
                    s.code.tree.splice((pos + 1)..remove_end, new_entries);
                }
            }
            Vec::new()
        }
        Msg::FilesIndexed(files) => {
            s.code.files_index = files;
            s.code.files_index_loaded = true;
            Vec::new()
        }
        Msg::SearchResults(hits) => {
            s.code.search_hits = hits;
            Vec::new()
        }
        Msg::FileLoaded { path, result } => {
            let clean_path = sanitize_terminal_text(&path);
            let file = match result {
                Ok(res) => OpenFile::from_read(res),
                Err(msg_s) => OpenFile::from_error(clean_path.clone(), msg_s),
            };
            if let Some(idx) = s.code.open_tabs.iter().position(|f| f.path == clean_path) {
                s.code.open_tabs[idx] = file;
                s.code.active_tab = idx;
            } else {
                if s.code.open_tabs.len() >= MAX_TABS {
                    s.code.open_tabs.remove(0);
                }
                s.code.open_tabs.push(file);
                s.code.active_tab = s.code.open_tabs.len().saturating_sub(1);
            }
            s.code.editor_scroll = 0;
            Vec::new()
        }
        Msg::StreamEvent(ev) => apply_stream_event(s, ev),
        Msg::StreamGap(reason) => {
            s.code.status_note = Some(sanitize_terminal_text(&reason));
            Vec::new()
        }
        Msg::StreamError { code, message } => {
            flush_delta(s);
            s.code.active_turn = false;
            s.code.streaming_active = false;
            if code == "turn_active" {
                let restore = s.code.last_user_prompt.take().unwrap_or_default();
                if !restore.is_empty() {
                    s.set_text(restore);
                }
                s.say(TURN_ACTIVE_MSG, Tone::Warn);
            } else {
                s.code
                    .conv
                    .push(ConvItem::Error(sanitize_terminal_text(&message)));
            }
            Vec::new()
        }
        Msg::StreamEnded => {
            flush_delta(s);
            s.code.streaming_active = false;
            Vec::new()
        }
        Msg::TurnActiveRejected(prompt) => {
            s.code.active_turn = true;
            s.code.streaming_active = false;
            if !prompt.is_empty() {
                s.set_text(prompt);
            }
            s.say(TURN_ACTIVE_MSG, Tone::Warn);
            Vec::new()
        }
        Msg::Cancelled => {
            s.code.active_turn = false;
            s.say("Stopping the current work.", Tone::Warn);
            Vec::new()
        }
        Msg::PtyCreated { pty_id, cols, rows } => {
            s.code.pty.reset_for_new_session(pty_id.clone(), rows, cols);
            if let (Some(cmd), Some(ref sid)) = (s.code.pending_run_cmd.take(), &s.code.session_id)
            {
                return vec![msg::Fx::Code(Fx::PtyInput {
                    session_id: sid.clone(),
                    pty_id,
                    data: cmd,
                })];
            }
            Vec::new()
        }
        Msg::PtyUnsupported => {
            s.code.pty.on_unsupported();
            Vec::new()
        }
        Msg::PtyError(err) => {
            s.code.pty.closed_note = Some(sanitize_terminal_text(&err));
            Vec::new()
        }
        Msg::EditorClosed { path, err } => {
            if let Some(e) = err {
                s.say(sanitize_terminal_text(&e), Tone::Warn);
            }
            if let Some(ref sid) = s.code.session_id {
                return vec![msg::Fx::Code(Fx::FetchFile {
                    session_id: sid.clone(),
                    path,
                })];
            }
            Vec::new()
        }
    }
}

fn flush_delta(s: &mut DeskState) {
    if !s.code.stream_delta_buf.is_empty() {
        let txt = std::mem::take(&mut s.code.stream_delta_buf);
        s.code.conv.push(ConvItem::Assistant(txt));
    }
}

fn apply_stream_event(s: &mut DeskState, ev: CodeStreamEvent) -> Vec<msg::Fx> {
    if let Some(seq) = ev.seq {
        if seq > 0 && !s.code.seen_seqs.insert(seq) {
            return Vec::new();
        }
        if seq > s.code.stream_seq {
            s.code.stream_seq = seq;
        }
    }

    match ev.event.as_str() {
        "code.user.message" => {
            let txt = ev
                .data
                .get("text")
                .or_else(|| ev.data.get("message"))
                .and_then(Value::as_str)
                .map(sanitize_multiline_text)
                .unwrap_or_default();
            if !txt.is_empty() && s.code.last_user_prompt.as_deref() != Some(txt.as_str()) {
                s.code.conv.push(ConvItem::User(txt));
            }
            s.code.last_user_prompt = None;
        }
        "code.turn.started" => {
            s.code.active_turn = true;
            s.code.stream_delta_buf.clear();
        }
        "code.message.delta" => {
            if let Some(delta) = ev
                .data
                .get("text")
                .or_else(|| ev.data.get("delta"))
                .and_then(Value::as_str)
            {
                s.code
                    .stream_delta_buf
                    .push_str(&sanitize_multiline_text(delta));
            }
        }
        "code.tool.call" => {
            flush_delta(s);
            let call_id = ev
                .data
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let tool = ev
                .data
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args = ev.data.get("args_summary").cloned().unwrap_or(Value::Null);
            let label = format_step_label(&tool, &args);
            s.code.conv.push(ConvItem::Step(StepItem {
                call_id,
                tool,
                label,
                ok: None,
                right: String::new(),
            }));
        }
        "code.tool.result" => {
            let call_id = ev.data.get("call_id").and_then(Value::as_str).unwrap_or("");
            let ok = ev.data.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let summary = ev
                .data
                .get("summary")
                .and_then(Value::as_str)
                .map(sanitize_multiline_text)
                .unwrap_or_default();
            if let Some(ConvItem::Step(step)) = s
                .code
                .conv
                .iter_mut()
                .rev()
                .find(|it| matches!(it, ConvItem::Step(st) if st.call_id == call_id))
            {
                step.ok = Some(ok);
                if step.tool == "code_run" {
                    step.right = if ok {
                        "passed".to_owned()
                    } else {
                        "failed".to_owned()
                    };
                    if !summary.is_empty() {
                        s.code.last_build_output = Some(summary);
                    }
                }
            }
        }
        "code.approval.required" => {
            let approval_id = ev
                .data
                .get("approval_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if approval_id.is_empty() {
                return Vec::new();
            }
            if s.code
                .waiting_approvals
                .iter()
                .any(|a| a.approval_id == approval_id)
            {
                return Vec::new();
            }
            let tool = ev.data.get("tool").and_then(Value::as_str).unwrap_or("");
            let preview = ev.data.get("preview").unwrap_or(&Value::Null);
            let is_edit = tool == "code.edit";
            if is_edit {
                let raw_diff = preview
                    .get("diff_preview")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let diff = parse_diff_preview(raw_diff);
                let path = preview
                    .get("path")
                    .and_then(Value::as_str)
                    .map(sanitize_terminal_text)
                    .filter(|p| !p.is_empty())
                    .or_else(|| (!diff.path.is_empty()).then(|| diff.path.clone()));
                s.code.waiting_approvals.push(PendingApproval {
                    approval_id,
                    kind: CardKind::Edit,
                    path: path.clone(),
                    command: None,
                    diff: Some(diff),
                    resolved: None,
                });
                if let (Some(p), Some(ref sid)) = (path, &s.code.session_id) {
                    return vec![msg::Fx::Code(Fx::FetchFile {
                        session_id: sid.clone(),
                        path: p,
                    })];
                }
            } else {
                let cmd = preview
                    .get("argv")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(sanitize_terminal_text)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .or_else(|| {
                        preview
                            .get("command")
                            .and_then(Value::as_str)
                            .map(sanitize_terminal_text)
                    })
                    .unwrap_or_else(|| sanitize_terminal_text(tool));
                s.code.waiting_approvals.push(PendingApproval {
                    approval_id,
                    kind: CardKind::Command,
                    path: None,
                    command: Some(cmd),
                    diff: None,
                    resolved: None,
                });
            }
        }
        "code.approval.resolved" => {
            let approval_id = ev
                .data
                .get("approval_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let outcome = ev.data.get("outcome").and_then(Value::as_str).unwrap_or("");
            let allowed = outcome == "allowed";
            s.code
                .waiting_approvals
                .retain(|a| a.approval_id != approval_id);
            s.code.conv.push(ConvItem::ApprovalResolved { allowed });
        }
        "code.edit.applied" => {
            let path = ev
                .data
                .get("path")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_default();
            if !path.is_empty() {
                let norm = normalize_rel_path(&path);
                let existed = s
                    .code
                    .tree
                    .iter()
                    .any(|e| normalize_rel_path(&e.path) == norm)
                    || s.code
                        .files_index
                        .iter()
                        .any(|p| normalize_rel_path(p) == norm)
                    || s.code
                        .open_tabs
                        .iter()
                        .any(|t| normalize_rel_path(&t.path) == norm)
                    || s.code
                        .edited_files
                        .keys()
                        .any(|p| normalize_rel_path(p) == norm);
                let created = ev
                    .data
                    .get("create")
                    .and_then(Value::as_bool)
                    .unwrap_or(!existed);
                s.code
                    .edited_files
                    .entry(path.clone())
                    .and_modify(|c| {
                        if created {
                            *c = true;
                        }
                    })
                    .or_insert(created);
                let mark = if created { 'A' } else { 'M' };
                for entry in &mut s.code.tree {
                    if normalize_rel_path(&entry.path) == norm {
                        entry.mark = Some(mark);
                    }
                }
                if s.code
                    .open_tabs
                    .iter()
                    .any(|f| normalize_rel_path(&f.path) == norm)
                {
                    if let Some(ref sid) = s.code.session_id {
                        return vec![msg::Fx::Code(Fx::FetchFile {
                            session_id: sid.clone(),
                            path,
                        })];
                    }
                }
            }
        }
        "code.turn.completed" => {
            flush_delta(s);
            s.code.active_turn = false;
            s.code.streaming_active = false;
            let status = ev
                .data
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            if status != "completed" {
                let msg = if status == "cancelled" || status == "stopped" {
                    "Stopped."
                } else {
                    "This did not work."
                };
                s.code.conv.push(ConvItem::Status(msg.to_owned()));
            }
        }
        "code.error" => {
            flush_delta(s);
            s.code.active_turn = false;
            s.code.streaming_active = false;
            let message = ev
                .data
                .get("message")
                .and_then(Value::as_str)
                .map(sanitize_terminal_text)
                .unwrap_or_else(|| "This did not work.".to_owned());
            s.code.conv.push(ConvItem::Error(message));
        }
        "code.pty.output" => {
            if let Some(data) = ev.data.get("data").and_then(Value::as_str) {
                s.code.pty.feed(data);
            }
        }
        "code.pty.exit" => {
            s.code.pty.on_exit();
        }
        _ => {}
    }
    Vec::new()
}

pub fn ask(s: &DeskState) -> Option<String> {
    s.code
        .waiting_approvals
        .first()
        .map(|a| a.approval_id.clone())
}

pub fn reveal(s: &mut DeskState, id: &str) {
    s.code.conv_scroll = 0;
    s.code.diff_scroll = 0;
    if let Some(ap) = s
        .code
        .waiting_approvals
        .iter()
        .find(|a| a.approval_id == id)
    {
        if let Some(ref p) = ap.path {
            if let Some(idx) = s.code.open_tabs.iter().position(|f| &f.path == p) {
                s.code.active_tab = idx;
            }
        }
        if let Some(ref diff) = ap.diff {
            if let Some(start) = diff.start_line {
                s.code.editor_scroll = start.saturating_sub(2) as i32;
            } else {
                s.code.editor_scroll = 0;
            }
        }
    }
}

pub fn can_type(s: &DeskState) -> bool {
    !s.code.pty.focused && s.code.enabled != Some(false)
}

pub fn place(_s: &DeskState) -> String {
    "code".to_owned()
}

/// Draw the Code room matching `prototype/app.mjs::code` and `06-code.md`.
pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;

    if s.code.enabled == Some(false) {
        let msg = "Code is turned off in sovereign.toml.";
        let tx = ((w - text::len(msg) as i32) / 2).max(2);
        c.put(tx, h / 2, msg, tones.muted, Ink::default());
        chrome::hints(c, &[("alt 0", "home"), ("ctrl k", "anything")]);
        return;
    }

    let lw = if s.details && w >= 124 { FILES_W } else { 0 };
    let aw = if w >= 96 {
        54.min((w as f64 * 0.36).floor() as i32)
    } else {
        w
    };
    let (_show_term_inline, show_term_overlay, ex, ew, term_h, _, _) =
        pty_layout(w, h, s.details, s.code.pty.open_overlay);
    let editor_shown = ew > 20 && !show_term_overlay;

    // 1. Files sidebar.
    if lw > 0 {
        draw_files_sidebar(c, s, 0, 1, lw, h - 2);
    }

    // Track whether the waiting Edit card's first diff line was actually drawn on screen.
    let mut first_diff_drawn = false;
    let waiting_first = s.code.waiting_approvals.first().cloned();
    let waiting_count = s.code.waiting_approvals.len();

    // 2. Editor area or terminal overlay.
    if show_term_overlay && ew > 20 {
        s.code.pty.draw(c, ex, 1, ew, h - 2);
        c.hit(ex, 1, ew, h - 2, msg::Act::Code(Act::FocusPty));
        s.code.editor_rect = (0, 0, 0, 0);
    } else if show_term_overlay {
        s.code.pty.draw(c, 0, 1, w, h - 2);
        c.hit(0, 1, w, h - 2, msg::Act::Code(Act::FocusPty));
        s.code.editor_rect = (0, 0, 0, 0);
        chrome::hints(c, &[("F6", "back to the message")]);
        return;
    } else if editor_shown {
        let ed_h = h - 2 - term_h;
        s.code.editor_rect = (ex, 1, ew, ed_h);
        // Register editor focus hit before draw_editor so tab hits win (LIFO).
        c.hit(ex, 1, ew, ed_h, msg::Act::Code(Act::FocusEditor));
        pane::rule(c, ex, pane::HEAD, ew);
        first_diff_drawn = draw_editor(c, s, ex, ew, ed_h, waiting_first.as_ref());
        if term_h > 0 {
            let ty = h - 1 - term_h;
            s.code.pty.draw(c, ex, ty, ew, term_h);
            // Avoid a double vertical rule (`││`) next to the Files pane divider when unfocused.
            if lw > 0 && !s.code.pty.focused {
                let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
                let h_bg = if plain { tones.canvas } else { tones.raised };
                let t_bg = if plain { tones.canvas } else { tones.surface };
                if term_h >= 2 {
                    c.put(ex, ty + 1, " ", h_bg, Ink { bg: Some(h_bg), ..Ink::default() });
                }
                for ry in (ty + 2)..(ty + term_h) {
                    c.put(ex, ry, " ", t_bg, Ink { bg: Some(t_bg), ..Ink::default() });
                }
            }
            c.hit(ex, ty, ew, term_h, msg::Act::Code(Act::FocusPty));
        }
    } else {
        s.code.editor_rect = (0, 0, 0, 0);
    }

    // 3. Conversation column.
    let conv_x = w - aw;
    let conv_bg = if ew > 20 { tones.surface } else { tones.canvas };
    c.fill(conv_x, 1, aw, h - 2, conv_bg);
    pane::rule(c, conv_x, pane::HEAD, aw);
    if lw > 0 {
        pane::divider(c, lw);
    }
    if ew > 20 {
        pane::divider(c, conv_x);
        if show_term_overlay {
            pane::joint(c, conv_x, pane::HEAD, "├");
            if lw > 0 {
                pane::joint(c, lw, pane::HEAD, "┤");
            }
        }
    }
    if term_h > 0 {
        let ty = h - 1 - term_h;
        if lw > 0 {
            pane::joint(c, lw, ty, "├");
        }
        pane::joint(c, conv_x, ty, "┤");
    }
    let inner_x = conv_x + 3;
    let inner_w = (aw - 6).max(8);

    let ct = chrome::composer(
        c,
        s,
        inner_x,
        h - 2,
        inner_w,
        None,
        "Ask for a change…  @ adds a file",
    );

    pane::title(c, inner_x, inner_w, "Agent");
    if let Some(br) = s.code.git_branch.as_deref().filter(|b| !b.is_empty()) {
        let br = text::cut(&format!("on {br}"), (inner_w - 8).max(1) as usize);
        let bx = inner_x + inner_w - text::len(&br) as i32;
        c.put(bx, pane::HEAD - 1, &br, tones.muted, Ink::default());
    }

    let content_top = pane::HEAD + if h >= 30 { 2 } else { 1 };
    let content_bottom = ct - 2;
    let vh = (content_bottom - content_top + 1).max(0);

    let (buttons_drawn, command_fully_drawn, inline_diff_drawn) = draw_conversation(
        c,
        s,
        inner_x,
        content_top,
        inner_w,
        vh,
        conv_bg,
        !editor_shown,
        waiting_first.as_ref(),
        waiting_count,
    );

    if !editor_shown {
        first_diff_drawn = inline_diff_drawn;
    }

    // S4: set shown_card ONLY when buttons AND first diff line (Edit) OR full command (Command) are really drawn.
    if let Some(ref card) = waiting_first {
        let ready = match card.kind {
            CardKind::Edit => buttons_drawn && first_diff_drawn,
            CardKind::Command => buttons_drawn && command_fully_drawn,
        };
        if ready {
            s.shown_card = Some(card.approval_id.clone());
        }
    }

    if s.code.pty.focused {
        chrome::hints(c, &[("F6", "back to the message")]);
    } else if waiting_first.is_some() {
        chrome::hints(
            c,
            &[
                ("ctrl y", "apply"),
                ("ctrl n", "skip"),
                ("ctrl p", "go to file"),
                ("F6", "terminal"),
                ("ctrl k", "anything"),
            ],
        );
    } else {
        chrome::hints(
            c,
            &[
                ("@", "add a file"),
                ("/", "test, fix, explain"),
                ("ctrl p", "go to file"),
                ("F6", "terminal"),
                ("ctrl k", "anything"),
            ],
        );
    }
}

fn draw_files_sidebar(c: &mut Canvas<msg::Act>, s: &DeskState, x: i32, y: i32, w: i32, h: i32) {
    let tones = c.tones;
    c.fill(x, y, w, h, tones.side);
    let changed = format!("{} changed", s.code.edited_files.len());
    let cw = text::len(&changed) as i32;
    let folder = folder_display_name(&s.code.repo_root);
    let header = if folder.is_empty() { "Files" } else { &folder };
    pane::rule(c, x, pane::HEAD, w);
    pane::title(c, x + 2, w - cw - 6, header);
    c.put(
        x + w - cw - 2,
        pane::HEAD - 1,
        &changed,
        tones.muted,
        Ink::default(),
    );

    let active_path = s
        .code
        .open_tabs
        .get(s.code.active_tab)
        .map(|f| f.path.as_str());
    let mut row = pane::HEAD + 1;
    let bottom = y + h - 1;
    if s.code.tree.is_empty() {
        c.put(x + 2, row + 1, "No files yet.", tones.muted, Ink::default());
    }
    for entry in &s.code.tree {
        if row >= bottom {
            break;
        }
        let on = active_path == Some(entry.path.as_str());
        if on {
            kit::row_bg(c, x + 1, row, w - 2, 1, tones.raised);
        }
        let indent = (entry.depth as i32 * 2).min(w - 8);
        let arrow = if entry.is_dir {
            if entry.expanded {
                "▾"
            } else {
                "▸"
            }
        } else {
            " "
        };
        c.put(
            x + 2 + indent,
            row,
            arrow,
            tones.faint,
            Ink {
                bg: Some(if on { tones.raised } else { tones.side }),
                ..Ink::default()
            },
        );
        let max_name = (w - 8 - indent).max(1) as usize;
        let fg = if on {
            tones.text
        } else if entry.mark.is_some() {
            tones.text2
        } else {
            tones.muted
        };
        c.put(
            x + 4 + indent,
            row,
            &text::cut(&entry.name, max_name),
            fg,
            Ink {
                bold: on,
                bg: Some(if on { tones.raised } else { tones.side }),
                ..Ink::default()
            },
        );
        if let Some(mark) = entry.mark {
            let mcol = if mark == 'A' { tones.ok } else { tones.warn };
            let mut buf = [0u8; 4];
            c.put(
                x + w - 3,
                row,
                mark.encode_utf8(&mut buf),
                mcol,
                Ink {
                    bg: Some(if on { tones.raised } else { tones.side }),
                    ..Ink::default()
                },
            );
        }
        let act = if entry.is_dir {
            msg::Act::Code(Act::ToggleDir(entry.path.clone()))
        } else {
            msg::Act::Code(Act::OpenFile(entry.path.clone()))
        };
        c.hit(x, row, w, 1, act);
        row += 1;
    }

    if s.code.tree_truncated && row < bottom {
        c.put(
            x + 2,
            row,
            &text::cut(
                "More files than shown. ctrl p finds them.",
                (w - 4).max(1) as usize,
            ),
            tones.muted,
            Ink {
                bg: Some(tones.side),
                ..Ink::default()
            },
        );
    }
}

fn draw_editor(
    c: &mut Canvas<msg::Act>,
    s: &mut DeskState,
    ex: i32,
    ew: i32,
    ed_h: i32,
    waiting: Option<&PendingApproval>,
) -> bool {
    let tones = c.tones;
    let mut first_diff_drawn = false;
    s.code.diff_row_anchors.clear();

    if s.code.open_tabs.is_empty() {
        pane::title(c, ex + 2, ew - 14, "Editor");
    }
    // Tabs row (y = 2, underline y = 3).
    let mut tx = ex + 2;
    for (i, tab) in s.code.open_tabs.iter().enumerate() {
        let on = i == s.code.active_tab;
        let name = tab.path.rsplit('/').next().unwrap_or(&tab.path);
        let nw = text::len(name) as i32;
        if tx + nw > ex + ew - 10 {
            break;
        }
        c.put(
            tx,
            2,
            name,
            if on { tones.text } else { tones.muted },
            Ink {
                bold: on,
                ..Ink::default()
            },
        );
        if on {
            let bar = "━".repeat(nw.max(0) as usize);
            c.put(tx, 3, &bar, tones.accent, Ink::default());
        }
        if s.code.edited_files.contains_key(&tab.path) {
            c.put(tx + nw + 1, 2, "●", tones.warn, Ink::default());
        }
        c.hit(tx, 2, nw + 2, 2, msg::Act::Code(Act::SelectTab(i)));
        tx += nw + 4;
    }

    let edit_diff = waiting.and_then(|ap| {
        if ap.kind == CardKind::Edit {
            ap.diff.as_ref()
        } else {
            None
        }
    });

    if let Some(diff) = edit_diff {
        let add_s = format!("+{}", diff.added);
        let rem_s = format!("−{}", diff.removed);
        let rx = ex + ew - (text::len(&add_s) + text::len(&rem_s) + 4) as i32;
        let ax = c.put(rx, 2, &add_s, tones.ok, Ink::default()) + 1;
        c.put(ax, 2, &rem_s, tones.bad, Ink::default());
    }

    let code_top = 4i32;
    let code_bottom = 1 + ed_h;
    let body_h = (code_bottom - code_top).max(0);
    if body_h <= 0 {
        return false;
    }

    let active_file = s.code.open_tabs.get(s.code.active_tab);
    let target_path = waiting.and_then(|ap| {
        if ap.kind == CardKind::Edit {
            ap.path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .or_else(|| {
                    ap.diff
                        .as_ref()
                        .map(|d| d.path.as_str())
                        .filter(|p| !p.trim().is_empty())
                })
                .map(normalize_rel_path)
        } else {
            None
        }
    });
    let file_matches_diff = match (active_file, target_path.as_deref()) {
        (Some(file), Some(tp)) => normalize_rel_path(&file.path) == tp,
        _ => false,
    };
    let ext = if edit_diff.is_some() {
        target_path
            .as_deref()
            .map(file_ext)
            .or_else(|| active_file.map(|f| file_ext(&f.path)))
            .unwrap_or("")
    } else {
        active_file.map(|f| file_ext(&f.path)).unwrap_or("")
    };

    // Render merged file + diff preview ONLY when active tab matches the Edit target path.
    // Otherwise render standalone diff under its own target-path header (never splicing into an unrelated file).
    if let Some(diff) = edit_diff {
        let mut rows: Vec<(DiffLineKind, Option<usize>, String)> = Vec::new();
        let mut first_diff_row_idx: Option<usize> = None;
        let standalone_mismatch = !file_matches_diff;

        if file_matches_diff {
            if let Some(file) = active_file {
                if file.error.is_none() && !diff.is_new_file {
                    if let (Some(a), Some(b)) = (diff.start_line, diff.end_line) {
                        let pre_end = a.saturating_sub(1).min(file.lines.len());
                        for (idx, line) in file.lines[..pre_end].iter().enumerate() {
                            rows.push((DiffLineKind::Context, Some(idx + 1), line.clone()));
                        }
                        first_diff_row_idx = Some(rows.len());
                        for dl in &diff.lines {
                            rows.push((dl.kind, dl.new_line.or(dl.old_line), dl.text.clone()));
                        }
                        let post_start = b.min(file.lines.len());
                        for (idx, line) in file.lines[post_start..].iter().enumerate() {
                            rows.push((
                                DiffLineKind::Context,
                                Some(post_start + idx + 1),
                                line.clone(),
                            ));
                        }
                    }
                }
            }
        }
        if first_diff_row_idx.is_none() {
            first_diff_row_idx = Some(0);
            for dl in &diff.lines {
                rows.push((dl.kind, dl.new_line.or(dl.old_line), dl.text.clone()));
            }
        }

        let (diff_top, diff_body_h) = if standalone_mismatch {
            let banner_path = target_path.as_deref().unwrap_or(&diff.path);
            let banner = format!("Changes for {banner_path}");
            c.fill(ex + 1, code_top, (ew - 2).max(0), 1, tones.raised);
            c.put(
                ex + 2,
                code_top,
                &text::cut(&banner, (ew - 4).max(1) as usize),
                tones.warn,
                Ink {
                    bold: true,
                    bg: Some(tones.raised),
                    ..Ink::default()
                },
            );
            (code_top + 1, (body_h - 1).max(0))
        } else {
            (code_top, body_h)
        };

        let scroll = s.code.editor_scroll.max(0) as usize;
        if let Some(fidx) = first_diff_row_idx {
            s.code.diff_row_anchors.push(fidx as i32);
            // Only arm shown_card when the diff belongs to the open tab (or no conflicting tab is open).
            if !standalone_mismatch && fidx >= scroll && fidx < scroll + diff_body_h as usize {
                first_diff_drawn = true;
            }
        }

        for (vi, (kind, line_no, txt)) in rows
            .iter()
            .skip(scroll)
            .take(diff_body_h as usize)
            .enumerate()
        {
            let y = diff_top + vi as i32;
            let (bg, marker, mcol) = match kind {
                DiffLineKind::New => (tones.add_bg, "+", tones.ok),
                DiffLineKind::Old => (tones.del_bg, "−", tones.bad),
                DiffLineKind::Context => (tones.canvas, " ", tones.faint),
            };
            c.fill(ex + 1, y, (ew - 2).max(0), 1, bg);
            let num = line_no
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".to_owned());
            c.put(
                ex + 2,
                y,
                &num,
                if *kind == DiffLineKind::Context {
                    tones.faint
                } else {
                    tones.muted
                },
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            c.put(
                ex + 7,
                y,
                marker,
                mcol,
                Ink {
                    bg: Some(bg),
                    ..Ink::default()
                },
            );
            code_line(c, ex + 9, y, (ew - 11).max(0), txt, ext, bg);
        }

        if diff.truncated {
            let warn_row = code_top + (rows.len().saturating_sub(scroll) as i32).min(body_h - 1);
            if warn_row >= code_top && warn_row < code_bottom {
                c.put(
                    ex + 2,
                    warn_row,
                    &text::cut(TRUNCATED_DIFF_MSG, (ew - 4).max(1) as usize),
                    tones.warn,
                    Ink::default(),
                );
            }
        }
        return first_diff_drawn;
    }

    // Plain file view.
    let Some(file) = active_file else {
        pane::empty(
            c,
            ex + 2,
            code_top,
            ew - 4,
            body_h,
            "No file open",
            "Open one to read it here while you talk to the agent.",
            &[
                ("ctrl p", "go to a file"),
                ("@", "add a file to your message"),
                ("F6", "use the terminal"),
            ],
        );
        return false;
    };
    if let Some(ref err) = file.error {
        c.put(
            ex + 3,
            code_top + 1,
            &text::cut(err, (ew - 6).max(1) as usize),
            tones.muted,
            Ink::default(),
        );
        return false;
    }
    let scroll = s.code.editor_scroll.max(0) as usize;
    for (vi, line) in file
        .lines
        .iter()
        .skip(scroll)
        .take(body_h as usize)
        .enumerate()
    {
        let y = code_top + vi as i32;
        let num = format!("{:>4}", scroll + vi + 1);
        c.put(ex + 2, y, &num, tones.faint, Ink::default());
        code_line(c, ex + 9, y, (ew - 11).max(0), line, ext, tones.canvas);
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn draw_conversation(
    c: &mut Canvas<msg::Act>,
    s: &mut DeskState,
    x: i32,
    y_top: i32,
    w: i32,
    vh: i32,
    bg: Rgb,
    inline_diff_mode: bool,
    waiting: Option<&PendingApproval>,
    waiting_count: usize,
) -> (bool, bool, bool) {
    if vh <= 0 || w <= 4 {
        return (false, false, false);
    }
    let tones = c.tones;
    let page_h = 260.max(vh + 80);
    let mut page = Canvas::<msg::Act>::new(w, page_h, bg, tones, c.look);
    let mut y = 0i32;

    if s.code.conv.is_empty() && !s.code.active_turn && waiting.is_none() {
        let subtitle = s
            .code
            .status_note
            .as_deref()
            .filter(|st| !st.is_empty())
            .unwrap_or("Or start with one of these.");
        pane::empty(
            c,
            x,
            y_top,
            w,
            vh,
            "Ask for a change",
            subtitle,
            &[
                ("/test", "run the tests"),
                ("/fix", "fix what is failing"),
                ("/explain", "explain the code"),
            ],
        );
        return (false, false, false);
    }

    let grouped = group_conv_items(&s.code.conv);
    for item in grouped {
        match item {
            GroupedItem::Single(ConvItem::User(msg_txt)) => {
                let cells = text::marks(msg_txt);
                let max_w = (w - 8).clamp(8, 46) as usize;
                let lines = text::wrap(&cells, max_w);
                let ly = lines.len().max(1) as i32;
                let tw = if ly > 1 {
                    max_w as i32
                } else {
                    (text::len(msg_txt) as i32).min(max_w as i32)
                };
                let bx = (w - tw - 4).max(0);
                kit::soft(&mut page, bx, y, tw + 4, ly + 2, tones.bubble);
                let (ny, _) = text::para(
                    &mut page,
                    bx + 2,
                    y + 1,
                    max_w as i32,
                    msg_txt,
                    tones.bubble_ink,
                    f64::INFINITY,
                    0,
                );
                y = ny + 2;
            }
            GroupedItem::Single(ConvItem::Assistant(txt)) => {
                let ny = text::doc(&mut page, 0, y, w, txt, f64::INFINITY);
                y = ny + 1;
            }
            GroupedItem::Single(ConvItem::Step(step)) => {
                let (mark, mcol) = match step.ok {
                    Some(true) => ("✓", tones.ok),
                    Some(false) => ("×", tones.bad),
                    None => (kit::spin(s.now, s.still), tones.accent_text),
                };
                page.put(
                    0,
                    y,
                    mark,
                    mcol,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                let r_w = text::len(&step.right) as i32;
                let label_max = (w - 3 - if r_w > 0 { r_w + 2 } else { 0 }).max(1) as usize;
                page.put(
                    2,
                    y,
                    &text::cut(&step.label, label_max),
                    tones.text2,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                if !step.right.is_empty() {
                    page.put(
                        w - r_w,
                        y,
                        &step.right,
                        tones.muted,
                        Ink {
                            bg: Some(bg),
                            ..Ink::default()
                        },
                    );
                }
                y += 1;
            }
            GroupedItem::ReadGroup { count, ok } => {
                let (mark, mcol) = match ok {
                    Some(true) => ("✓", tones.ok),
                    Some(false) => ("×", tones.bad),
                    None => (kit::spin(s.now, s.still), tones.accent_text),
                };
                page.put(
                    0,
                    y,
                    mark,
                    mcol,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                let label = format!("Read {count} files");
                page.put(
                    2,
                    y,
                    &text::cut(&label, (w - 3).max(1) as usize),
                    tones.text2,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                y += 1;
            }
            GroupedItem::Single(ConvItem::ApprovalResolved { allowed }) => {
                let (mark, label, col) = if *allowed {
                    ("✓", "Applied", tones.ok)
                } else {
                    ("–", "Skipped", tones.muted)
                };
                page.put(
                    0,
                    y,
                    mark,
                    col,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                page.put(
                    2,
                    y,
                    label,
                    col,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                y += 1;
            }
            GroupedItem::Single(ConvItem::Error(err)) => {
                let (ny, _) = text::para(&mut page, 0, y, w, err, tones.bad, f64::INFINITY, 0);
                y = ny + 1;
            }
            GroupedItem::Single(ConvItem::Status(st)) => {
                let (ny, _) = text::para(&mut page, 0, y, w, st, tones.muted, f64::INFINITY, 0);
                y = ny + 1;
            }
        }
    }

    if !s.code.stream_delta_buf.is_empty() {
        let ny = text::doc(&mut page, 0, y, w, &s.code.stream_delta_buf, f64::INFINITY);
        y = ny + 1;
    } else if s.code.active_turn {
        kit::shimmer(&mut page, 0, y, "Working on it", s.now, s.still);
        y += 2;
    }

    let mut card_cmd_range: Option<(i32, i32)> = None;
    let mut card_inline_diff_row: Option<i32> = None;
    let mut card_button_row: Option<i32> = None;

    if let Some(card) = waiting {
        y += 1;
        let suffix = if waiting_count > 1 {
            format!("  1 of {waiting_count}")
        } else {
            String::new()
        };
        let (title, allow_label, deny_label) = match card.kind {
            CardKind::Edit => (format!("Make this change?{suffix}"), "Apply", "Skip"),
            CardKind::Command => (format!("Run this command?{suffix}"), "Run", "Skip"),
        };

        page.put(
            0,
            y,
            "▌",
            tones.warn,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        page.put(
            2,
            y,
            &text::cut(&title, (w - 2).max(1) as usize),
            tones.text,
            Ink {
                bold: true,
                bg: Some(bg),
                ..Ink::default()
            },
        );
        y += 1;

        match card.kind {
            CardKind::Edit => {
                let note = if let Some(ref d) = card.diff {
                    let p = card.path.as_deref().unwrap_or(&d.path);
                    format!("{p} · +{} −{}", d.added, d.removed)
                } else {
                    card.path.clone().unwrap_or_default()
                };
                page.put(
                    0,
                    y,
                    "▌",
                    tones.warn,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                page.put(
                    2,
                    y,
                    &text::cut(&note, (w - 2).max(1) as usize),
                    tones.muted,
                    Ink {
                        bg: Some(bg),
                        ..Ink::default()
                    },
                );
                y += 1;

                if inline_diff_mode {
                    if let Some(ref d) = card.diff {
                        let max_diff_h = (vh / 2).max(2) as usize;
                        let ds = s.code.diff_scroll.max(0) as usize;
                        let first_row = y;
                        let mut drew_any = false;
                        for dl in d.lines.iter().skip(ds).take(max_diff_h) {
                            let (dbg, m, mc) = match dl.kind {
                                DiffLineKind::New => (tones.add_bg, "+", tones.ok),
                                DiffLineKind::Old => (tones.del_bg, "−", tones.bad),
                                DiffLineKind::Context => (bg, " ", tones.faint),
                            };
                            page.fill(2, y, (w - 2).max(0), 1, dbg);
                            page.put(
                                2,
                                y,
                                m,
                                mc,
                                Ink {
                                    bg: Some(dbg),
                                    ..Ink::default()
                                },
                            );
                            page.put(
                                4,
                                y,
                                &text::cut(&dl.text, (w - 4).max(1) as usize),
                                tones.text2,
                                Ink {
                                    bg: Some(dbg),
                                    ..Ink::default()
                                },
                            );
                            y += 1;
                            drew_any = true;
                        }
                        if d.truncated {
                            page.put(
                                2,
                                y,
                                &text::cut(TRUNCATED_DIFF_MSG, (w - 2).max(1) as usize),
                                tones.warn,
                                Ink {
                                    bg: Some(bg),
                                    ..Ink::default()
                                },
                            );
                            y += 1;
                        }
                        if drew_any && ds == 0 {
                            card_inline_diff_row = Some(first_row);
                        }
                    }
                }
            }
            CardKind::Command => {
                let cmd_text = card.command.as_deref().unwrap_or("");
                let start_y = y;
                let (ny, _) = text::para(
                    &mut page,
                    2,
                    y,
                    (w - 2).max(4),
                    cmd_text,
                    tones.text2,
                    f64::INFINITY,
                    0,
                );
                for row in start_y..ny {
                    page.put(
                        0,
                        row,
                        "▌",
                        tones.warn,
                        Ink {
                            bg: Some(bg),
                            ..Ink::default()
                        },
                    );
                }
                card_cmd_range = Some((start_y, ny));
                y = ny;
            }
        }

        y += 1;
        card_button_row = Some(y);
        let next_x = kit::button(
            &mut page,
            0,
            y,
            allow_label,
            "ctrl y",
            msg::Act::Allow,
            true,
        );
        kit::button(
            &mut page,
            next_x,
            y,
            deny_label,
            "ctrl n",
            msg::Act::Deny,
            false,
        );
        y += 1;
    }

    let max_scroll = (y - vh).max(0);
    s.code.conv_scroll = s.code.conv_scroll.clamp(0, max_scroll);
    let sy = max_scroll - s.code.conv_scroll;
    let vis_end = sy + vh;
    c.blit(&page, sy, x, y_top, vh.min(y));

    let buttons_drawn = card_button_row.is_some_and(|r| r >= sy && r < vis_end);
    let command_fully_drawn = card_cmd_range.is_some_and(|(a, b)| a >= sy && b <= vis_end);
    let inline_diff_drawn = card_inline_diff_row.is_some_and(|r| r >= sy && r < vis_end);

    if y > vh {
        kit::scrollbar(c, x + w + 1, y_top, vh, y, sy, |row| {
            let frac = row as f64 / (vh - 1).max(1) as f64;
            msg::Act::ScrollTo((((y - vh) as f64 * (1.0 - frac)) + 0.5).floor() as i32)
        });
    }

    (buttons_drawn, command_fully_drawn, inline_diff_drawn)
}

fn spawn_events_supervisor(ctx: Ctx, session_id: String, after: i64) {
    tokio::spawn(async move {
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<SupervisedUpdate<CodeStreamEvent>>();
        let client = ctx.client.clone();
        let sid = session_id.clone();
        tokio::spawn(async move {
            client
                .stream_code_events_supervised(
                    &sid,
                    after,
                    ReconnectPolicy::default(),
                    cancel_rx,
                    ev_tx,
                )
                .await;
        });
        while let Some(update) = ev_rx.recv().await {
            match update {
                SupervisedUpdate::Event(ev) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::StreamEvent(ev)));
                }
                SupervisedUpdate::Gap { reason, .. } => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::StreamGap(reason)));
                }
                SupervisedUpdate::Error { code, message } => {
                    let _ = ctx
                        .tx
                        .send(msg::Msg::Code(Msg::StreamError { code, message }));
                    break;
                }
                SupervisedUpdate::Closed => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::StreamEnded));
                    break;
                }
                SupervisedUpdate::InstanceReset { .. }
                | SupervisedUpdate::Snapshot(_)
                | SupervisedUpdate::Reconnecting { .. } => {}
            }
        }
    });
}

pub async fn run(fx: Fx, ctx: Ctx) {
    match fx {
        Fx::Init => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.code_config().await {
                Ok(Some(cfg)) => {
                    let enabled = cfg.enabled;
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::Config(Some(cfg))));
                    if !enabled {
                        return;
                    }
                    match ctx.client.list_code_sessions().await {
                        Ok(sessions) => {
                            let newest_active =
                                sessions.into_iter().rev().find(|s| s.active == Some(true));
                            if let Some(sess) = newest_active {
                                let _ = ctx.tx.send(msg::Msg::Code(Msg::Session(sess)));
                            } else {
                                match ctx.client.create_code_session(None).await {
                                    Ok(created) => {
                                        let _ = ctx.tx.send(msg::Msg::Code(Msg::Session(created)));
                                    }
                                    Err(err) => {
                                        let _ = ctx
                                            .tx
                                            .send(msg::Msg::Code(Msg::ConfigErr(err.message)));
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            let _ = ctx.tx.send(msg::Msg::Code(Msg::ConfigErr(err.message)));
                        }
                    }
                }
                Ok(None) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::Config(None)));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::ConfigErr(err.message)));
                }
            }
        }
        Fx::CreateSession => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.create_code_session(None).await {
                Ok(sess) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::Session(sess)));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        sanitize_terminal_text(&err.message),
                    ));
                }
            }
        }
        Fx::LoadFiles { session_id, path } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx
                .client
                .list_code_files(&session_id, path.as_deref(), Some(1))
                .await
            {
                Ok(resp) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::Files { path, resp }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        sanitize_terminal_text(&err.message),
                    ));
                }
            }
        }
        Fx::IndexFiles { session_id } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let mut all = Vec::new();
            match ctx.client.list_code_files(&session_id, None, Some(1)).await {
                Ok(top) => {
                    let entries = if !top.entries.is_empty() {
                        top.entries
                    } else {
                        top.files
                    };
                    for item in entries {
                        if all.len() >= MAX_INDEX_FILES {
                            break;
                        }
                        if item.ends_with('/') {
                            let dir = item.trim_end_matches('/');
                            if let Ok(sub) = ctx
                                .client
                                .list_code_files(&session_id, Some(dir), Some(3))
                                .await
                            {
                                let list = if !sub.files.is_empty() {
                                    sub.files
                                } else {
                                    sub.entries
                                };
                                for f in list {
                                    if all.len() >= MAX_INDEX_FILES {
                                        break;
                                    }
                                    if !f.ends_with('/') {
                                        all.push(sanitize_terminal_text(&f));
                                    }
                                }
                            }
                        } else {
                            all.push(sanitize_terminal_text(&item));
                        }
                    }
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::FilesIndexed(all)));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        sanitize_terminal_text(&err.message),
                    ));
                }
            }
        }
        Fx::SearchCode { session_id, query } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.search_code(&session_id, &query, false).await {
                Ok(res) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::SearchResults(res.matches)));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        sanitize_terminal_text(&err.message),
                    ));
                }
            }
        }
        Fx::FetchFile { session_id, path } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.get_code_file(&session_id, &path).await {
                Ok(res) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::FileLoaded {
                        path,
                        result: Ok(res),
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::FileLoaded {
                        path,
                        result: Err(plain_file_error(&err)),
                    }));
                }
            }
        }
        Fx::SendMessage {
            session_id,
            prompt,
            model_id,
        } => {
            let req = CodeMessageRequest {
                prompt: prompt.clone(),
                model_id,
                enable_thinking: false,
            };
            let (tx, mut rx) = mpsc::unbounded_channel::<CodeStreamUpdate>();
            let client = ctx.client.clone();
            let sid = session_id.clone();
            tokio::spawn(async move {
                client.stream_code_message(&sid, &req, tx).await;
            });
            let mut last_seq = 0i64;
            let mut saw_terminal = false;
            while let Some(upd) = rx.recv().await {
                match upd {
                    CodeStreamUpdate::Event(ev) => {
                        if let Some(sq) = ev.seq {
                            last_seq = last_seq.max(sq);
                        }
                        if matches!(
                            ev.event.as_str(),
                            "code.turn.completed" | "code.error" | "done" | "error"
                        ) {
                            saw_terminal = true;
                        }
                        let _ = ctx.tx.send(msg::Msg::Code(Msg::StreamEvent(ev)));
                    }
                    CodeStreamUpdate::Error { code, message } => {
                        saw_terminal = true;
                        if code == "turn_active" {
                            let _ = ctx.tx.send(msg::Msg::Code(Msg::TurnActiveRejected(prompt)));
                            return;
                        }
                        let _ = ctx
                            .tx
                            .send(msg::Msg::Code(Msg::StreamError { code, message }));
                    }
                    CodeStreamUpdate::StreamEnded => break,
                }
            }
            if !saw_terminal {
                spawn_events_supervisor(ctx, session_id, last_seq);
            } else {
                let _ = ctx.tx.send(msg::Msg::Code(Msg::StreamEnded));
            }
        }
        Fx::SubscribeEvents { session_id, after } => {
            spawn_events_supervisor(ctx, session_id, after);
        }
        Fx::CancelTurn { session_id } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            match ctx.client.cancel_code_session(&session_id).await {
                Ok(_) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::Cancelled));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Toast(
                        Tone::Warn,
                        format!(
                            "Could not stop the current work: {}",
                            sanitize_terminal_text(&err.message)
                        ),
                    ));
                }
            }
        }
        Fx::CreatePty {
            session_id,
            cols,
            rows,
        } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let req = CreatePtyRequest {
                cols: Some(cols),
                rows: Some(rows),
                cwd: None,
            };
            match ctx.client.create_code_pty(&session_id, &req).await {
                Ok(created) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::PtyCreated {
                        pty_id: created.pty_id,
                        cols: created.cols.unwrap_or(cols),
                        rows: created.rows.unwrap_or(rows),
                    }));
                }
                Err(err) if err.status == 501 => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::PtyUnsupported));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Code(Msg::PtyError(err.message)));
                }
            }
        }
        Fx::PtyInput {
            session_id,
            pty_id,
            data,
        } => {
            // Interactive terminal keystrokes must not block behind metadata HTTP fetches.
            let _ = ctx
                .client
                .send_code_pty_input(&session_id, &pty_id, &data)
                .await;
        }
        Fx::PtyResize {
            session_id,
            pty_id,
            cols,
            rows,
        } => {
            let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
                return;
            };
            let _ = ctx
                .client
                .resize_code_pty(&session_id, &pty_id, cols, rows)
                .await;
        }
        Fx::ClosePty { session_id, pty_id } => {
            // Teardown must not block behind metadata HTTP fetches.
            let _ = ctx.client.close_code_pty(&session_id, &pty_id).await;
        }
        Fx::OpenEditor {
            repo_root,
            path,
            line,
        } => {
            let root = PathBuf::from(&repo_root);
            let candidate = root.join(&path);
            if !is_path_inside_repo(&root, &candidate) {
                let _ = ctx.tx.send(msg::Msg::Code(Msg::EditorClosed {
                    path,
                    err: Some("That path is outside the repository folder.".to_owned()),
                }));
                return;
            }
            let visual = std::env::var("VISUAL").ok();
            let editor = std::env::var("EDITOR").ok();
            let spec = resolve_editor_spec(visual.as_deref(), editor.as_deref());
            let err = match build_editor_command(&spec, &candidate, line) {
                Some(mut cmd) => match cmd.status() {
                    Ok(_) => None,
                    Err(e) => Some(format!("Could not start editor: {e}")),
                },
                None => Some("No editor command configured.".to_owned()),
            };
            let _ = ctx.tx.send(msg::Msg::Code(Msg::EditorClosed { path, err }));
        }
    }
}
