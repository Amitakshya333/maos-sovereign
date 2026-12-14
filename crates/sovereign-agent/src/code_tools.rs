use crate::approval::{ApprovalHub, ApprovalOutcome, CancelSignal};
use crate::loop_runner::AgentAuditSink;
use crate::paths::{
    canonicalize_best_effort, relative_display_path, resolve_confined_dir_with_deny,
    resolve_confined_read_with_deny, resolve_confined_write_with_deny,
    validate_confined_write_with_deny,
};
use crate::ring::mail::wrap_evidence;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_llm::ToolDefinition;
use sovereign_safety::canonical_json;
use sovereign_sandbox::{normalize_repo_argv, run_repo_command, validate_repo_argv};
use sovereign_types::{ApprovalRequest, SovereignError, ToolCall};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

pub const MAX_CODE_TOOL_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_CODE_LIST_ENTRIES: usize = 200;
const MAX_CODE_SEARCH_MATCHES: usize = 50;
const MAX_CODE_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
const MAX_CODE_READ_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CODE_READ_LINES: usize = 400;
const DEFAULT_CODE_READ_LINES: usize = 200;
const MAX_DIFF_PREVIEW_CHARS: usize = 2000;

/// Monotonically-numbered Code turn events streamed to the HTTP SSE layer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum CodeEvent {
    #[serde(rename = "code.turn.started")]
    TurnStarted { turn_id: String },
    #[serde(rename = "code.message.delta")]
    MessageDelta { turn_id: String, text: String },
    #[serde(rename = "code.tool.call")]
    ToolCall {
        turn_id: String,
        call_id: String,
        tool: String,
        args_summary: Value,
    },
    #[serde(rename = "code.tool.result")]
    ToolResult {
        turn_id: String,
        call_id: String,
        ok: bool,
        summary: String,
        bytes: usize,
    },
    #[serde(rename = "code.approval.required")]
    ApprovalRequired {
        turn_id: String,
        call_id: String,
        approval_id: String,
        tool: String,
        risk: String,
        preview: Value,
    },
    #[serde(rename = "code.approval.resolved")]
    ApprovalResolved {
        approval_id: String,
        outcome: String,
    },
    #[serde(rename = "code.edit.applied")]
    EditApplied {
        path: String,
        start_line: usize,
        end_line: usize,
        new_sha256: String,
    },
    #[serde(rename = "code.turn.completed")]
    TurnCompleted {
        turn_id: String,
        tool_calls: usize,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    #[serde(rename = "code.error")]
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        code: String,
        message: String,
    },
}

impl CodeEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::TurnStarted { .. } => "code.turn.started",
            Self::MessageDelta { .. } => "code.message.delta",
            Self::ToolCall { .. } => "code.tool.call",
            Self::ToolResult { .. } => "code.tool.result",
            Self::ApprovalRequired { .. } => "code.approval.required",
            Self::ApprovalResolved { .. } => "code.approval.resolved",
            Self::EditApplied { .. } => "code.edit.applied",
            Self::TurnCompleted { .. } => "code.turn.completed",
            Self::Error { .. } => "code.error",
        }
    }
}

pub type SessionReads = HashMap<PathBuf, [u8; 32]>;

pub struct CodeToolResult {
    pub ok: bool,
    pub output: String,
    pub summary: String,
    pub bytes: usize,
    pub cancelled: bool,
}

pub struct CodeToolExecCtx<'a> {
    pub repo_root: &'a Path,
    pub deny_roots: &'a [PathBuf],
    pub approvals: &'a Arc<ApprovalHub>,
    pub audit: &'a dyn AgentAuditSink,
    pub cancel: &'a CancelSignal,
    pub tx: &'a mpsc::Sender<CodeEvent>,
    pub session_id: &'a str,
    pub turn_id: &'a str,
    pub owner_user_id: Option<&'a str>,
    pub approval_timeout: Duration,
    pub session_reads: &'a mut SessionReads,
}

/// Exact compact 5-tool OpenAI schema set for `ModelRole::Code`.
pub fn code_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::function(
            "code_list",
            "List files under a repo-relative directory.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 3 }
                },
                "required": ["path"]
            }),
        ),
        ToolDefinition::function(
            "code_search",
            "Find lines containing a literal string in repo files.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "glob": { "type": "string" }
                },
                "required": ["query"]
            }),
        ),
        ToolDefinition::function(
            "code_read",
            "Read lines of one repo file. Returns numbered lines.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"]
            }),
        ),
        ToolDefinition::function(
            "code_edit",
            "Edit a file you have read: pass whole_file=true (for files <= 200 lines) with full file contents in new_text, OR pass append=true to append new_text as trailing line(s), OR pass start_line and end_line (end_line = start_line - 1 to insert). Set create=true to make a new file.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 0 },
                    "new_text": { "type": "string" },
                    "create": { "type": "boolean" },
                    "whole_file": { "type": "boolean" },
                    "append": { "type": "boolean" }
                },
                "required": ["path", "new_text"]
            }),
        ),
        ToolDefinition::function(
            "code_run",
            "Run one allowed command (cargo check/test/build/clippy/run, git status/diff/log) in the repo. Cannot open browsers or launch live localhost preview URLs.",
            json!({
                "type": "object",
                "properties": {
                    "argv": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": 8
                    }
                },
                "required": ["argv"]
            }),
        ),
    ]
}

/// Build an args summary containing ONLY paths/globs/argv (never file contents or query text).
pub fn summarize_code_tool_args(tool_name: &str, args: &Value) -> Value {
    match tool_name {
        "code_list" => json!({
            "path": args.get("path").and_then(Value::as_str).unwrap_or("."),
            "depth": args.get("depth").and_then(Value::as_u64),
        }),
        "code_search" => json!({
            "glob": args.get("glob").and_then(Value::as_str),
        }),
        "code_read" => json!({
            "path": args.get("path").and_then(Value::as_str).unwrap_or(""),
            "start_line": args.get("start_line").and_then(Value::as_u64),
            "end_line": args.get("end_line").and_then(Value::as_u64),
        }),
        "code_edit" => json!({
            "path": args.get("path").and_then(Value::as_str).unwrap_or(""),
            "start_line": args.get("start_line").and_then(Value::as_u64),
            "end_line": args.get("end_line").and_then(Value::as_u64),
            "create": args.get("create").and_then(Value::as_bool).unwrap_or(false),
            "whole_file": args.get("whole_file").and_then(Value::as_bool).unwrap_or(false),
            "append": args.get("append").and_then(Value::as_bool).unwrap_or(false),
        }),
        "code_run" => json!({
            "argv": args.get("argv").cloned().unwrap_or_else(|| json!([])),
        }),
        _ => json!({}),
    }
}

pub fn effective_deny_roots(repo_root: &Path, deny_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = deny_roots.to_vec();
    let git_dir = repo_root.join(".git");
    if !roots.contains(&git_dir) {
        roots.push(git_dir);
    }
    let canon_git = canonicalize_best_effort(repo_root).join(".git");
    if !roots.contains(&canon_git) {
        roots.push(canon_git);
    }
    roots
}

pub fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(sha256_bytes(bytes))
}

fn tool_err_json(error: &str, hint: &str) -> CodeToolResult {
    let payload = json!({
        "error": error,
        "hint": hint,
    })
    .to_string();
    let bytes = payload.len();
    CodeToolResult {
        ok: false,
        output: payload,
        summary: format!("{error}: {hint}"),
        bytes,
        cancelled: false,
    }
}

fn map_path_err(err: SovereignError) -> CodeToolResult {
    match err {
        SovereignError::PolicyDenied(msg) => tool_err_json("policy_denied", &msg),
        SovereignError::InvalidInput(msg) => tool_err_json("invalid_path", &msg),
        other => tool_err_json("io_error", &other.to_string()),
    }
}

pub async fn execute_code_tool(ctx: &mut CodeToolExecCtx<'_>, call: &ToolCall) -> CodeToolResult {
    let deny = effective_deny_roots(ctx.repo_root, ctx.deny_roots);
    match call.name.as_str() {
        "code_list" => exec_code_list(ctx.repo_root, &deny, &call.arguments),
        "code_search" => exec_code_search(ctx.repo_root, &deny, &call.arguments),
        "code_read" => exec_code_read(ctx.repo_root, &deny, &call.arguments, ctx.session_reads),
        "code_edit" => exec_code_edit(ctx, &deny, call).await,
        "code_run" => exec_code_run(ctx, &deny, call).await,
        unknown => tool_err_json(
            "unknown_tool",
            &format!("tool '{unknown}' is not available in code mode"),
        ),
    }
}

fn is_path_under_any(path: &Path, roots: &[PathBuf]) -> bool {
    let cand = comparable_for_walk(&canonicalize_best_effort(path));
    roots.iter().any(|r| {
        let deny = comparable_for_walk(&canonicalize_best_effort(r));
        cand.starts_with(&deny)
    })
}

fn comparable_for_walk(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        PathBuf::from(stripped.to_ascii_lowercase().replace('/', "\\"))
    } else {
        PathBuf::from(stripped)
    }
}

fn should_skip_walk_dir(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules")
}

/// Basic `.gitignore` support shared by tree listing and file search.
///
/// Supported patterns: `name/` (any directory with that basename),
/// `name` (any file or directory with that basename), `*.ext` (any file with
/// that extension), and `a/b` or `a/b/` (repo-root-anchored prefix; a trailing
/// `/` matches directories only). Blank lines, `#` comments and `!`
/// negations are ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitignoreRule {
    DirName(String),
    BaseName(String),
    Extension(String),
    Anchored { prefix: String, dir_only: bool },
}

pub fn parse_gitignore(content: &str) -> Vec<GitignoreRule> {
    let mut rules = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        if let Some(dir) = line.strip_suffix('/') {
            let dir = dir.trim_matches('/');
            if dir.is_empty() || dir.contains('*') {
                continue;
            }
            if dir.contains('/') {
                rules.push(GitignoreRule::Anchored {
                    prefix: dir.to_owned(),
                    dir_only: true,
                });
            } else {
                rules.push(GitignoreRule::DirName(dir.to_owned()));
            }
            continue;
        }
        if let Some(ext) = line.strip_prefix("*.") {
            if !ext.is_empty() && !ext.contains('/') && !ext.contains('*') {
                rules.push(GitignoreRule::Extension(ext.to_owned()));
            }
            continue;
        }
        if line.contains('/') {
            rules.push(GitignoreRule::Anchored {
                prefix: line.trim_matches('/').to_owned(),
                dir_only: false,
            });
            continue;
        }
        if line.contains('*') {
            continue;
        }
        rules.push(GitignoreRule::BaseName(line.to_owned()));
    }
    rules
}

pub fn load_gitignore_rules(repo_root: &Path) -> Vec<GitignoreRule> {
    std::fs::read_to_string(repo_root.join(".gitignore"))
        .map(|content| parse_gitignore(&content))
        .unwrap_or_default()
}

fn anchored_matches(rel_parts: &[String], prefix: &str) -> bool {
    let rel = rel_parts.join("/");
    rel == *prefix || rel.starts_with(&format!("{prefix}/"))
}

/// `parent_parts` are the repo-relative components of the entry's parent dir.
pub fn gitignore_skips_dir(
    rules: &[GitignoreRule],
    parent_parts: &[String],
    name: &str,
) -> bool {
    let mut rel_parts: Vec<String> = parent_parts.to_vec();
    rel_parts.push(name.to_owned());
    for rule in rules {
        match rule {
            GitignoreRule::DirName(n) if n == name => return true,
            GitignoreRule::BaseName(n) if n == name => return true,
            GitignoreRule::Anchored { prefix, .. } if anchored_matches(&rel_parts, prefix) => {
                return true;
            }
            _ => {}
        }
    }
    // Nested beneath an ignored directory: the walker prunes the parent, but
    // direct queries must agree.
    parent_parts.iter().any(|p| {
        rules
            .iter()
            .any(|r| matches!(r, GitignoreRule::DirName(n) if n == p))
    })
}

/// `parent_parts` are the repo-relative components of the entry's parent dir.
pub fn gitignore_skips_file(
    rules: &[GitignoreRule],
    parent_parts: &[String],
    name: &str,
) -> bool {
    let mut rel = String::new();
    for (i, part) in parent_parts.iter().enumerate() {
        if i > 0 {
            rel.push('/');
        }
        rel.push_str(part);
    }
    if !rel.is_empty() {
        rel.push('/');
    }
    rel.push_str(name);
    for rule in rules {
        match rule {
            GitignoreRule::BaseName(n) if n == name => return true,
            GitignoreRule::Extension(ext)
                if name.contains('.') && name.rsplit('.').next().is_some_and(|e| e == ext) =>
            {
                return true;
            }
            GitignoreRule::Anchored { prefix, .. }
                if rel == **prefix || rel.starts_with(&format!("{prefix}/")) =>
            {
                return true;
            }
            _ => {}
        }
    }
    // Contents of an ignored directory are ignored too.
    parent_parts.iter().any(|p| {
        rules
            .iter()
            .any(|r| matches!(r, GitignoreRule::DirName(n) if n == p))
    })
}

/// Confined directory listing shared between `code_list` and `GET /api/code/sessions/{id}/files`.
#[derive(Debug, Clone)]
pub struct CodeListOutput {
    pub path: String,
    pub entries: Vec<String>,
    pub truncated: bool,
}

/// List confined entries under `repo_root` (excluding symlinks, `deny_roots`, `.git`, `target`, `node_modules`).
pub fn list_code_entries(
    repo_root: &Path,
    deny: &[PathBuf],
    rel_dir: Option<&str>,
    depth: usize,
) -> sovereign_types::Result<CodeListOutput> {
    let raw_path = rel_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".");
    let depth = depth.clamp(1, 3);
    let target_dir = resolve_confined_dir_with_deny(repo_root, deny, raw_path)?;

    let rules = load_gitignore_rules(repo_root);
    let mut entries = Vec::new();
    let mut truncated = false;
    collect_dir_entries(
        repo_root,
        &target_dir,
        deny,
        &rules,
        1,
        depth,
        &mut entries,
        &mut truncated,
    );
    entries.sort();

    Ok(CodeListOutput {
        path: raw_path.to_owned(),
        entries,
        truncated,
    })
}

fn exec_code_list(repo_root: &Path, deny: &[PathBuf], args: &Value) -> CodeToolResult {
    let depth = args
        .get("depth")
        .and_then(Value::as_u64)
        .unwrap_or(2) as usize;
    let listed = match list_code_entries(
        repo_root,
        deny,
        args.get("path").and_then(Value::as_str),
        depth,
    ) {
        Ok(l) => l,
        Err(e) => return map_path_err(e),
    };

    let payload = json!({
        "ok": true,
        "path": listed.path,
        "count": listed.entries.len(),
        "entries": listed.entries,
        "truncated": listed.truncated,
    })
    .to_string();
    let bounded = clip_utf8_bytes(&payload, MAX_CODE_TOOL_OUTPUT_BYTES);
    let bytes = bounded.len();
    CodeToolResult {
        ok: true,
        output: bounded,
        summary: format!("listed {} entries under {}", listed.entries.len(), listed.path),
        bytes,
        cancelled: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_dir_entries(
    repo_root: &Path,
    dir: &Path,
    deny: &[PathBuf],
    rules: &[GitignoreRule],
    cur_depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
    truncated: &mut bool,
) {
    if out.len() >= MAX_CODE_LIST_ENTRIES {
        *truncated = true;
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = read_dir.flatten().collect();
    children.sort_by_key(|e| e.file_name());
    let parent_rel: Vec<String> = dir
        .strip_prefix(repo_root)
        .map(|r| {
            r.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();

    for entry in children {
        if out.len() >= MAX_CODE_LIST_ENTRIES {
            *truncated = true;
            return;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_path_under_any(&path, deny) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if meta.is_dir() {
            if should_skip_walk_dir(&name_str)
                || gitignore_skips_dir(rules, &parent_rel, &name_str)
            {
                continue;
            }
        } else if gitignore_skips_file(rules, &parent_rel, &name_str) {
            continue;
        }
        let mut disp = relative_display_path(repo_root, &path);
        if meta.is_dir() {
            disp.push('/');
        }
        out.push(disp);
        if meta.is_dir() && cur_depth < max_depth {
            collect_dir_entries(
                repo_root,
                &path,
                deny,
                rules,
                cur_depth + 1,
                max_depth,
                out,
                truncated,
            );
        }
    }
}

fn exec_code_search(repo_root: &Path, deny: &[PathBuf], args: &Value) -> CodeToolResult {
    let Some(query) = args.get("query").and_then(Value::as_str) else {
        return tool_err_json("invalid_args", "query string is required");
    };
    if query.is_empty() {
        return tool_err_json("invalid_args", "query must not be empty");
    }
    let glob = args
        .get("glob")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let root_dir = match resolve_confined_dir_with_deny(repo_root, deny, ".") {
        Ok(p) => p,
        Err(e) => return map_path_err(e),
    };

    let mut matches = Vec::new();
    let mut truncated = false;
    search_dir_recursive(
        &root_dir,
        &root_dir,
        deny,
        query,
        glob,
        &mut matches,
        &mut truncated,
    );

    let count = matches.len();
    let raw_text = if matches.is_empty() {
        "no matches".to_owned()
    } else {
        let mut s = matches.join("\n");
        if truncated {
            s.push_str("\n... [matches truncated]");
        }
        s
    };
    let wrapped = wrap_evidence(&clip_utf8_bytes(&raw_text, MAX_CODE_TOOL_OUTPUT_BYTES - 256));
    let payload = json!({
        "ok": true,
        "count": count,
        "truncated": truncated,
        "matches": wrapped,
    })
    .to_string();
    let bytes = payload.len();
    CodeToolResult {
        ok: true,
        output: payload,
        summary: format!("{count} match(es)"),
        bytes,
        cancelled: false,
    }
}

fn search_dir_recursive(
    repo_root: &Path,
    dir: &Path,
    deny: &[PathBuf],
    query: &str,
    glob: Option<&str>,
    matches: &mut Vec<String>,
    truncated: &mut bool,
) {
    if matches.len() >= MAX_CODE_SEARCH_MATCHES {
        *truncated = true;
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = read_dir.flatten().collect();
    children.sort_by_key(|e| e.file_name());

    for entry in children {
        if matches.len() >= MAX_CODE_SEARCH_MATCHES {
            *truncated = true;
            return;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_path_under_any(&path, deny) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() {
            if !should_skip_walk_dir(&name) {
                search_dir_recursive(repo_root, &path, deny, query, glob, matches, truncated);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_CODE_SEARCH_FILE_BYTES {
            continue;
        }
        let rel = relative_display_path(repo_root, &path);
        if let Some(pat) = glob {
            if !glob_matches(pat, &rel) {
                continue;
            }
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            if line.contains(query) {
                let clipped_line = clip_utf8_bytes(line, 240);
                matches.push(format!("{rel}:{}: {clipped_line}", idx + 1));
                if matches.len() >= MAX_CODE_SEARCH_MATCHES {
                    *truncated = true;
                    return;
                }
            }
        }
    }
}

/// Simple glob matcher supporting `*`, `?`, and `**` against `/` relative paths.
pub fn glob_matches(pattern: &str, rel_path: &str) -> bool {
    let pat = pattern.replace('\\', "/");
    let target = rel_path.replace('\\', "/");
    if !pat.contains('/') {
        let file_name = target.rsplit('/').next().unwrap_or(&target);
        return wildcard_match(pat.as_bytes(), file_name.as_bytes());
    }
    wildcard_match_path(pat.as_bytes(), target.as_bytes())
}

fn wildcard_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while t < text.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

fn wildcard_match_path(pat: &[u8], text: &[u8]) -> bool {
    // Support `**/` and `*` across path segments cleanly.
    let pat_str = std::str::from_utf8(pat).unwrap_or("");
    let txt_str = std::str::from_utf8(text).unwrap_or("");
    let p_segs: Vec<&str> = pat_str.split('/').collect();
    let t_segs: Vec<&str> = txt_str.split('/').collect();
    match_segments(&p_segs, &t_segs)
}

fn match_segments(pat: &[&str], txt: &[&str]) -> bool {
    if pat.is_empty() {
        return txt.is_empty();
    }
    if pat[0] == "**" {
        if match_segments(&pat[1..], txt) {
            return true;
        }
        return !txt.is_empty() && match_segments(pat, &txt[1..]);
    }
    if txt.is_empty() {
        return false;
    }
    wildcard_match(pat[0].as_bytes(), txt[0].as_bytes()) && match_segments(&pat[1..], &txt[1..])
}

fn exec_code_read(
    repo_root: &Path,
    deny: &[PathBuf],
    args: &Value,
    session_reads: &mut SessionReads,
) -> CodeToolResult {
    let Some(raw_path) = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err_json("invalid_args", "path string is required");
    };

    let canon = match resolve_confined_read_with_deny(repo_root, deny, raw_path) {
        Ok(p) => p,
        Err(e) => return map_path_err(e),
    };

    let Ok(meta) = fs::metadata(&canon) else {
        return tool_err_json("io_error", "failed reading file metadata");
    };
    if meta.len() > MAX_CODE_READ_FILE_BYTES {
        return tool_err_json(
            "file_too_large",
            &format!("file exceeds {} bytes", MAX_CODE_READ_FILE_BYTES),
        );
    }

    let bytes = match fs::read(&canon) {
        Ok(b) => b,
        Err(e) => return tool_err_json("io_error", &format!("failed reading '{raw_path}': {e}")),
    };
    let hash = sha256_bytes(&bytes);
    session_reads.insert(canon.clone(), hash);

    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();

    let start_line = args
        .get("start_line")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let requested_end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or_else(|| start_line.saturating_add(DEFAULT_CODE_READ_LINES - 1));
    let end_line = requested_end
        .min(start_line.saturating_add(MAX_CODE_READ_LINES - 1))
        .min(total_lines);

    let mut numbered = String::new();
    if total_lines > 0 && start_line <= total_lines && end_line >= start_line {
        for (offset, line) in lines[(start_line - 1)..end_line].iter().enumerate() {
            numbered.push_str(&format!("{}: {}\n", start_line + offset, line));
        }
    }

    let clipped = clip_utf8_bytes(&numbered, MAX_CODE_TOOL_OUTPUT_BYTES - 256);
    let wrapped = wrap_evidence(&clipped);
    let rel = relative_display_path(repo_root, &canon);
    let payload = json!({
        "ok": true,
        "path": rel,
        "total_lines": total_lines,
        "start_line": start_line,
        "end_line": end_line,
        "sha256": hex::encode(hash),
        "content": wrapped,
    })
    .to_string();
    let out_bytes = payload.len();
    CodeToolResult {
        ok: true,
        output: payload,
        summary: format!("read {rel} lines {start_line}..{end_line} of {total_lines}"),
        bytes: out_bytes,
        cancelled: false,
    }
}

async fn exec_code_edit(
    ctx: &mut CodeToolExecCtx<'_>,
    deny: &[PathBuf],
    call: &ToolCall,
) -> CodeToolResult {
    let Some(raw_path) = call
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err_json("invalid_args", "path string is required");
    };
    let Some(new_text) = call.arguments.get("new_text").and_then(Value::as_str) else {
        return tool_err_json("invalid_args", "new_text string is required");
    };
    let create = call
        .arguments
        .get("create")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // CM-10: create=true accepts redundant whole_file=true without error.
    let whole_file = !create
        && call
            .arguments
            .get("whole_file")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    // C-02: append=true appends new_text as trailing line(s) without line numbers.
    // Like whole_file, a redundant append=true alongside create=true is ignored.
    let append = !create
        && call
            .arguments
            .get("append")
            .and_then(Value::as_bool)
            .unwrap_or(false);

    let (mut target_path, rel_path, old_bytes, old_sha256, updated_text, start_line, end_line) =
        if create {
            // CM-08: validate confinement & parents read-only before approval; mkdir happens after Allowed.
            let target = match validate_confined_write_with_deny(ctx.repo_root, deny, raw_path) {
                Ok(p) => p,
                Err(e) => return map_path_err(e),
            };
            if target.exists() {
                return tool_err_json(
                    "already_exists",
                    "file already exists; call code_read then code_edit without create=true",
                );
            }
            let rel = relative_display_path(ctx.repo_root, &target);
            (
                target,
                rel,
                Vec::new(),
                None,
                new_text.to_owned(),
                1usize,
                0usize,
            )
        } else {
            let canon = match resolve_confined_read_with_deny(ctx.repo_root, deny, raw_path) {
                Ok(p) => p,
                Err(e) => return map_path_err(e),
            };
            let Some(recorded_hash) = ctx.session_reads.get(&canon).copied() else {
                return tool_err_json("stale_read", "call code_read on this path first");
            };
            let current_bytes = match fs::read(&canon) {
                Ok(b) => b,
                Err(e) => {
                    return tool_err_json("io_error", &format!("failed reading '{raw_path}': {e}"))
                }
            };
            let current_hash = sha256_bytes(&current_bytes);
            if current_hash != recorded_hash {
                return tool_err_json(
                    "stale_read",
                    "file changed since last code_read; call code_read on this path first",
                );
            }

            let current_text = match std::str::from_utf8(&current_bytes) {
                Ok(t) => t,
                Err(_) => {
                    return tool_err_json("binary_file", "cannot line-edit non-UTF-8 file");
                }
            };

            let (start_line, end_line) = if whole_file {
                if append {
                    return tool_err_json(
                        "invalid_args",
                        "pass either append=true or whole_file=true, not both",
                    );
                }
                let line_count = current_text.lines().count();
                if line_count > 200 {
                    return tool_err_json(
                        "invalid_args",
                        "whole_file=true is limited to files <= 200 lines; pass start_line and end_line",
                    );
                }
                (1usize, line_count)
            } else if append {
                // Append without line numbers: insert after the last line.
                let line_count = current_text.lines().count();
                (line_count + 1, line_count)
            } else {
                let line_count = current_text.lines().count();
                let Some(start_u64) = call.arguments.get("start_line").and_then(Value::as_u64)
                else {
                    return tool_err_json(
                        "invalid_args",
                        &format!(
                            "either pass whole_file=true (for files <= 200 lines; '{raw_path}' has {line_count} lines) with the full file in new_text, pass append=true to append trailing line(s), or provide both start_line and end_line",
                        ),
                    );
                };
                if start_u64 == 0 {
                    return tool_err_json("invalid_args", "start_line must be >= 1");
                }
                let Some(end_u64) = call.arguments.get("end_line").and_then(Value::as_u64) else {
                    return tool_err_json(
                        "invalid_args",
                        &format!(
                            "end_line is required (got start_line={start_u64} without end_line for '{raw_path}'). To insert/append at line {start_u64}, pass end_line = start_line - 1 (e.g. {{\"path\":\"{raw_path}\",\"start_line\":{start_u64},\"end_line\":{},\"new_text\":\"...\"}}). For files <= 200 lines ('{raw_path}' has {line_count} lines), you can instead pass whole_file=true with the complete file contents in new_text, or pass append=true to append trailing line(s) without line numbers",
                            start_u64.saturating_sub(1),
                        ),
                    );
                };
                (start_u64 as usize, end_u64 as usize)
            };

            let updated = match apply_line_edit(current_text, start_line, end_line, new_text) {
                Ok(u) => u,
                Err(res) => return res,
            };
            let rel = relative_display_path(ctx.repo_root, &canon);
            (
                canon,
                rel,
                current_bytes,
                Some(hex::encode(current_hash)),
                updated,
                start_line,
                end_line,
            )
        };

    let new_sha256_bytes = sha256_bytes(updated_text.as_bytes());
    let new_sha256 = hex::encode(new_sha256_bytes);
    let old_text_str = String::from_utf8_lossy(&old_bytes);
    let diff_preview = build_diff_preview(
        &rel_path,
        &old_text_str,
        &updated_text,
        start_line,
        end_line,
        create,
    );

    let approval_id = format!("cap_{}", Uuid::new_v4().simple());
    if let Err(err) = ctx.audit.record_event(json!({
        "kind": "code_tool",
        "phase": "intent",
        "tool": "code_edit",
        "run_id": ctx.turn_id,
        "session_id": ctx.session_id,
        "path": rel_path,
        "old_sha256": old_sha256,
        "new_sha256": new_sha256,
        "approval_id": approval_id,
        "outcome": "pending",
    })) {
        return tool_err_json("audit_failed", &format!("audit write failed: {err}"));
    }

    let preview_args = json!({
        "path": rel_path,
        "start_line": start_line,
        "end_line": end_line,
        "create": create,
        "diff_preview": diff_preview,
    });
    let rx = match ctx.approvals.register_request_for_user(
        ApprovalRequest {
            id: approval_id.clone(),
            tool: "code.edit".to_owned(),
            args: preview_args.clone(),
            risk: "medium".to_owned(),
        },
        ctx.owner_user_id.map(str::to_owned),
    ) {
        Ok(rx) => rx,
        Err(err) => {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_edit",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "path": rel_path,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            return tool_err_json("approval_failed", &err.to_string());
        }
    };

    let _ = ctx
        .tx
        .send(CodeEvent::ApprovalRequired {
            turn_id: ctx.turn_id.to_owned(),
            call_id: call.id.clone(),
            approval_id: approval_id.clone(),
            tool: "code.edit".to_owned(),
            risk: "medium".to_owned(),
            preview: preview_args,
        })
        .await;

    let outcome = ctx
        .approvals
        .wait_for_decision(&approval_id, rx, ctx.approval_timeout, ctx.cancel)
        .await;

    let outcome_label = match outcome {
        ApprovalOutcome::Allowed => "allowed",
        ApprovalOutcome::Denied => "denied",
        ApprovalOutcome::TimedOut => "timed_out",
        ApprovalOutcome::Cancelled => "cancelled",
    };
    let _ = ctx
        .tx
        .send(CodeEvent::ApprovalResolved {
            approval_id: approval_id.clone(),
            outcome: outcome_label.to_owned(),
        })
        .await;

    if outcome != ApprovalOutcome::Allowed {
        let _ = ctx.audit.record_event(json!({
            "kind": "code_tool",
            "phase": "result",
            "tool": "code_edit",
            "run_id": ctx.turn_id,
            "session_id": ctx.session_id,
            "path": rel_path,
            "approval_id": approval_id,
            "outcome": "denied",
        }));
        return CodeToolResult {
            ok: false,
            output: json!({ "error": "denied" }).to_string(),
            summary: format!("edit {outcome_label}: {rel_path}"),
            bytes: 18,
            cancelled: outcome == ApprovalOutcome::Cancelled,
        };
    }

    if create {
        target_path = match resolve_confined_write_with_deny(ctx.repo_root, deny, raw_path) {
            Ok(p) => p,
            Err(e) => {
                let _ = ctx.audit.record_event(json!({
                    "kind": "code_tool",
                    "phase": "result",
                    "tool": "code_edit",
                    "run_id": ctx.turn_id,
                    "session_id": ctx.session_id,
                    "path": rel_path,
                    "approval_id": approval_id,
                    "outcome": "error",
                }));
                return map_path_err(e);
            }
        };
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = ctx.audit.record_event(json!({
                    "kind": "code_tool",
                    "phase": "result",
                    "tool": "code_edit",
                    "run_id": ctx.turn_id,
                    "session_id": ctx.session_id,
                    "path": rel_path,
                    "approval_id": approval_id,
                    "outcome": "error",
                }));
                return tool_err_json(
                    "already_exists",
                    "file was created concurrently while awaiting approval",
                );
            }
            Err(e) => {
                let _ = ctx.audit.record_event(json!({
                    "kind": "code_tool",
                    "phase": "result",
                    "tool": "code_edit",
                    "run_id": ctx.turn_id,
                    "session_id": ctx.session_id,
                    "path": rel_path,
                    "approval_id": approval_id,
                    "outcome": "error",
                }));
                return tool_err_json("io_error", &format!("failed creating '{rel_path}': {e}"));
            }
        };
        if let Err(e) = file.write_all(updated_text.as_bytes()) {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_edit",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "path": rel_path,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            return tool_err_json("io_error", &format!("failed writing '{rel_path}': {e}"));
        }
    } else {
        // Re-check hash right before writing so concurrent modifications cannot sneak past approval.
        let latest = match fs::read(&target_path) {
            Ok(b) => b,
            Err(e) => {
                let _ = ctx.audit.record_event(json!({
                    "kind": "code_tool",
                    "phase": "result",
                    "tool": "code_edit",
                    "run_id": ctx.turn_id,
                    "session_id": ctx.session_id,
                    "path": rel_path,
                    "approval_id": approval_id,
                    "outcome": "error",
                }));
                return tool_err_json("io_error", &format!("failed re-reading file: {e}"));
            }
        };
        if sha256_bytes(&latest) != sha256_bytes(&old_bytes) {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_edit",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "path": rel_path,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            return tool_err_json(
                "stale_read",
                "file changed while awaiting approval; call code_read on this path first",
            );
        }
        if let Err(e) = fs::write(&target_path, updated_text.as_bytes()) {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_edit",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "path": rel_path,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            return tool_err_json("io_error", &format!("failed writing '{rel_path}': {e}"));
        }
    }

    let canon_after = fs::canonicalize(&target_path).unwrap_or(target_path);
    ctx.session_reads.insert(canon_after, new_sha256_bytes);

    let _ = ctx.audit.record_event(json!({
        "kind": "code_tool",
        "phase": "result",
        "tool": "code_edit",
        "run_id": ctx.turn_id,
        "session_id": ctx.session_id,
        "path": rel_path,
        "old_sha256": old_sha256,
        "new_sha256": new_sha256,
        "approval_id": approval_id,
        "outcome": "ok",
    }));

    let _ = ctx
        .tx
        .send(CodeEvent::EditApplied {
            path: rel_path.clone(),
            start_line,
            end_line,
            new_sha256: new_sha256.clone(),
        })
        .await;

    let payload = json!({
        "ok": true,
        "path": rel_path,
        "start_line": start_line,
        "end_line": end_line,
        "new_sha256": new_sha256,
    })
    .to_string();
    let bytes = payload.len();
    CodeToolResult {
        ok: true,
        output: payload,
        summary: format!("edited {rel_path}"),
        bytes,
        cancelled: false,
    }
}

async fn exec_code_run(
    ctx: &mut CodeToolExecCtx<'_>,
    deny: &[PathBuf],
    call: &ToolCall,
) -> CodeToolResult {
    let Some(argv_vals) = call.arguments.get("argv").and_then(Value::as_array) else {
        return tool_err_json("invalid_args", "argv array of strings is required");
    };
    let mut argv = Vec::with_capacity(argv_vals.len());
    for item in argv_vals {
        let Some(s) = item.as_str() else {
            return tool_err_json("invalid_args", "every argv item must be a string");
        };
        argv.push(s.to_owned());
    }

    let raw_argv = argv;
    let argv = match normalize_repo_argv(&raw_argv) {
        Ok(normalized) => normalized,
        Err(err) => return tool_err_json("policy_denied", &err.to_string()),
    };

    // Gate G1: reject outside allowlist BEFORE requesting approval.
    if let Err(err) = validate_repo_argv(&argv) {
        return tool_err_json("policy_denied", &err.to_string());
    }

    let canon_cwd = match resolve_confined_dir_with_deny(ctx.repo_root, deny, ".") {
        Ok(p) => p,
        Err(e) => return map_path_err(e),
    };

    let argv_canon = canonical_json(&json!(argv));
    let argv_sha256 = sha256_hex(argv_canon.as_bytes());
    let approval_id = format!("cap_{}", Uuid::new_v4().simple());

    // Fail-closed intent audit before approval/spawn.
    if let Err(err) = ctx.audit.record_event(json!({
        "kind": "code_tool",
        "phase": "intent",
        "tool": "code_run",
        "run_id": ctx.turn_id,
        "session_id": ctx.session_id,
        "argv_sha256": argv_sha256,
        "cwd": canon_cwd.display().to_string(),
        "approval_id": approval_id,
        "outcome": "pending",
    })) {
        return tool_err_json("audit_failed", &format!("audit write failed: {err}"));
    }

    let preview_args = json!({
        "argv": argv,
        "cwd": canon_cwd.display().to_string(),
        "approval_id": approval_id,
        "notice": "Build scripts and test binaries run with local user privileges, scoped by this approval.",
    });

    let rx = match ctx.approvals.register_request_for_user(
        ApprovalRequest {
            id: approval_id.clone(),
            tool: "code.run".to_owned(),
            args: preview_args.clone(),
            risk: "high".to_owned(),
        },
        ctx.owner_user_id.map(str::to_owned),
    ) {
        Ok(rx) => rx,
        Err(err) => {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_run",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "argv_sha256": argv_sha256,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            return tool_err_json("approval_failed", &err.to_string());
        }
    };

    let _ = ctx
        .tx
        .send(CodeEvent::ApprovalRequired {
            turn_id: ctx.turn_id.to_owned(),
            call_id: call.id.clone(),
            approval_id: approval_id.clone(),
            tool: "code.run".to_owned(),
            risk: "high".to_owned(),
            preview: preview_args,
        })
        .await;

    let outcome = ctx
        .approvals
        .wait_for_decision(&approval_id, rx, ctx.approval_timeout, ctx.cancel)
        .await;
    let outcome_label = match outcome {
        ApprovalOutcome::Allowed => "allowed",
        ApprovalOutcome::Denied => "denied",
        ApprovalOutcome::TimedOut => "timed_out",
        ApprovalOutcome::Cancelled => "cancelled",
    };
    let _ = ctx
        .tx
        .send(CodeEvent::ApprovalResolved {
            approval_id: approval_id.clone(),
            outcome: outcome_label.to_owned(),
        })
        .await;

    if outcome != ApprovalOutcome::Allowed {
        let _ = ctx.audit.record_event(json!({
            "kind": "code_tool",
            "phase": "result",
            "tool": "code_run",
            "run_id": ctx.turn_id,
            "session_id": ctx.session_id,
            "argv_sha256": argv_sha256,
            "approval_id": approval_id,
            "outcome": "denied",
        }));
        return CodeToolResult {
            ok: false,
            output: json!({ "error": "denied" }).to_string(),
            summary: format!("command {outcome_label}: {}", argv.join(" ")),
            bytes: 18,
            cancelled: outcome == ApprovalOutcome::Cancelled,
        };
    }

    match run_repo_command(&argv, &canon_cwd).await {
        Ok(out) => {
            let stdout_bytes = out.stdout.len();
            let stderr_bytes = out.stderr.len();
            let ok = !out.timed_out && out.exit_code == 0;
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_run",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "argv_sha256": argv_sha256,
                "approval_id": approval_id,
                "exit_code": out.exit_code,
                "timed_out": out.timed_out,
                "stdout_bytes": stdout_bytes,
                "stderr_bytes": stderr_bytes,
                "outcome": if ok { "ok" } else { "error" },
            }));
            let timeout_note = if out.timed_out {
                Some("stopped after 120s (long-running programs: use the terminal)")
            } else {
                None
            };
            let combined_stdout = wrap_evidence(&clip_utf8_bytes(&out.stdout, 12 * 1024));
            let combined_stderr = wrap_evidence(&clip_utf8_bytes(&out.stderr, 12 * 1024));
            let mut payload_val = json!({
                "ok": ok,
                "exit_code": out.exit_code,
                "timed_out": out.timed_out,
                "stdout": combined_stdout,
                "stderr": combined_stderr,
            });
            if let (Some(msg), Some(obj)) = (timeout_note, payload_val.as_object_mut()) {
                obj.insert("error".to_owned(), json!(msg));
            }
            let payload = payload_val.to_string();
            let bytes = payload.len();
            CodeToolResult {
                ok,
                output: payload,
                summary: if let Some(msg) = timeout_note {
                    format!("{} {msg}", argv.join(" "))
                } else {
                    format!(
                        "{} -> exit {}{}",
                        argv.join(" "),
                        out.exit_code,
                        if out.timed_out { " (timed out)" } else { "" }
                    )
                },
                bytes,
                cancelled: false,
            }
        }
        Err(err) => {
            let _ = ctx.audit.record_event(json!({
                "kind": "code_tool",
                "phase": "result",
                "tool": "code_run",
                "run_id": ctx.turn_id,
                "session_id": ctx.session_id,
                "argv_sha256": argv_sha256,
                "approval_id": approval_id,
                "outcome": "error",
            }));
            tool_err_json("spawn_error", &err.to_string())
        }
    }
}

fn apply_line_edit(
    current: &str,
    start_line: usize,
    end_line: usize,
    new_text: &str,
) -> std::result::Result<String, CodeToolResult> {
    if end_line + 1 < start_line {
        return Err(tool_err_json(
            "invalid_range",
            "end_line must be >= start_line - 1",
        ));
    }
    let uses_crlf = current.contains("\r\n");
    let eol = if uses_crlf { "\r\n" } else { "\n" };
    let had_trailing_newline = current.ends_with('\n');

    let mut lines: Vec<String> = current.lines().map(str::to_owned).collect();
    let line_count = lines.len();

    let is_insert = end_line + 1 == start_line;
    if is_insert {
        if start_line > line_count + 1 {
            return Err(tool_err_json(
                "invalid_range",
                &format!("file has {line_count} lines; insert start_line must be <= {}", line_count + 1),
            ));
        }
        let insert_idx = start_line - 1;
        let replacement: Vec<String> = split_replacement_lines(new_text);
        lines.splice(insert_idx..insert_idx, replacement);
    } else {
        if start_line > line_count || end_line > line_count {
            return Err(tool_err_json(
                "invalid_range",
                &format!("file has {line_count} lines; adjust start_line..end_line"),
            ));
        }
        let replacement: Vec<String> = split_replacement_lines(new_text);
        lines.splice((start_line - 1)..end_line, replacement);
    }

    let mut out = lines.join(eol);
    if !lines.is_empty() && (had_trailing_newline || new_text.ends_with('\n')) {
        out.push_str(eol);
    }
    Ok(out)
}

fn split_replacement_lines(new_text: &str) -> Vec<String> {
    if new_text.is_empty() {
        return Vec::new();
    }
    let trimmed = new_text.strip_suffix("\r\n").or_else(|| new_text.strip_suffix('\n')).unwrap_or(new_text);
    trimmed
        .split('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s).to_owned())
        .collect()
}

fn build_diff_preview(
    rel_path: &str,
    old_text: &str,
    new_text: &str,
    start_line: usize,
    end_line: usize,
    create: bool,
) -> String {
    let mut preview = if create {
        format!("+++ {rel_path} (new file)\n")
    } else {
        format!("--- {rel_path}\n+++ {rel_path} (lines {start_line}..{end_line})\n")
    };
    if !create {
        let old_lines: Vec<&str> = old_text.lines().collect();
        if start_line >= 1 && end_line >= start_line && end_line <= old_lines.len() {
            for line in &old_lines[(start_line - 1)..end_line] {
                preview.push_str("- ");
                preview.push_str(line);
                preview.push('\n');
            }
        }
    }
    for line in new_text.lines() {
        preview.push_str("+ ");
        preview.push_str(line);
        preview.push('\n');
    }
    clip_utf8_bytes(&preview, MAX_DIFF_PREVIEW_CHARS)
}

fn clip_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_owned();
    out.push_str("...[truncated]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct TestAudit(Mutex<Vec<Value>>);

    impl TestAudit {
        fn new() -> Self {
            Self(Mutex::new(Vec::new()))
        }
    }

    impl AgentAuditSink for TestAudit {
        fn record_event(&self, payload: Value) -> sovereign_types::Result<u64> {
            let mut guard = self.0.lock().unwrap();
            guard.push(payload);
            Ok(guard.len() as u64)
        }
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "sovereign_code_tools_{label}_{}",
                Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn code_edit_requires_end_line_unless_whole_file_or_create() {
        let tmp = TempDirGuard::new("missing_end_line");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();

        let approvals = Arc::new(ApprovalHub::new());
        let audit = TestAudit::new();
        let cancel = CancelSignal::new();
        let (tx, _rx) = mpsc::channel(16);
        let mut session_reads = SessionReads::new();
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit,
            cancel: &cancel,
            tx: &tx,
            session_id: "s1",
            turn_id: "t1",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut session_reads,
        };

        let read_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "r1".into(),
                name: "code_read".into(),
                arguments: json!({ "path": "src/lib.rs" }),
            },
        )
        .await;
        assert!(read_res.ok);

        let err_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "e1".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "start_line": 1,
                    "new_text": "pub fn v() -> i32 { 2 }"
                }),
            },
        )
        .await;
        assert!(!err_res.ok);
        assert!(err_res.output.contains("invalid_args"));
        assert!(err_res.output.contains("end_line is required"));
        assert_eq!(approvals.pending_count(), 0);
    }

    #[tokio::test]
    async fn code_edit_whole_file_enforces_line_limit_stale_read_and_applies_full_diff() {
        let tmp = TempDirGuard::new("whole_file");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        let small = repo.join("src/lib.rs");
        fs::write(&small, "pub fn a() -> i32 { 1 }\npub fn b() -> i32 { 2 }\n").unwrap();

        let big_body = (1..=201)
            .map(|i| format!("pub fn f{i}() -> i32 {{ {i} }}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(repo.join("src/big.rs"), big_body).unwrap();

        let approvals = Arc::new(ApprovalHub::new());
        let audit = TestAudit::new();
        let cancel = CancelSignal::new();
        let (tx, mut rx) = mpsc::channel(32);
        let mut session_reads = SessionReads::new();

        // Stale-read guard must still apply to whole_file=true before read.
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit,
            cancel: &cancel,
            tx: &tx,
            session_id: "s2",
            turn_id: "t2",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut session_reads,
        };
        let unread_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "wf_unread".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "whole_file": true,
                    "new_text": "pub fn a() -> i32 { 10 }\n"
                }),
            },
        )
        .await;
        assert!(!unread_res.ok);
        assert!(unread_res.output.contains("stale_read"));

        // >200 lines must be rejected cleanly.
        assert!(
            execute_code_tool(
                &mut ctx,
                &ToolCall {
                    id: "r_big".into(),
                    name: "code_read".into(),
                    arguments: json!({ "path": "src/big.rs" }),
                },
            )
            .await
            .ok
        );
        let big_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "wf_big".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/big.rs",
                    "whole_file": true,
                    "new_text": "fn x() {}\n"
                }),
            },
        )
        .await;
        assert!(!big_res.ok);
        assert!(big_res.output.contains("whole_file=true is limited to files <= 200 lines"));

        // Read small file, approve whole_file=true edit, verify preview + edited contents.
        assert!(
            execute_code_tool(
                &mut ctx,
                &ToolCall {
                    id: "r_small".into(),
                    name: "code_read".into(),
                    arguments: json!({ "path": "src/lib.rs" }),
                },
            )
            .await
            .ok
        );

        let approvals_bg = Arc::clone(&approvals);
        let (preview_tx, preview_rx) = tokio::sync::oneshot::channel();
        let watcher = tokio::spawn(async move {
            let mut captured = None;
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired {
                    approval_id,
                    preview,
                    ..
                } = ev
                {
                    captured = Some(preview);
                    approvals_bg.resolve(&approval_id, true).unwrap();
                    break;
                }
            }
            let _ = preview_tx.send(captured);
        });

        let ok_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "wf_ok".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "whole_file": true,
                    "new_text": "pub fn a() -> i32 { 10 }\npub fn b() -> i32 { 20 }\n"
                }),
            },
        )
        .await;
        assert!(ok_res.ok, "expected whole_file edit ok, got: {}", ok_res.output);
        let _ = watcher.await;
        let preview = preview_rx.await.unwrap().expect("approval preview captured");
        assert_eq!(preview["start_line"], 1);
        assert_eq!(preview["end_line"], 2);
        let diff = preview["diff_preview"].as_str().unwrap_or("");
        assert!(diff.contains("- pub fn a() -> i32 { 1 }"));
        assert!(diff.contains("+ pub fn a() -> i32 { 10 }"));
        assert_eq!(
            fs::read_to_string(&small).unwrap(),
            "pub fn a() -> i32 { 10 }\npub fn b() -> i32 { 20 }\n"
        );

        // summarize_code_tool_args includes whole_file without new_text.
        let summary = summarize_code_tool_args(
            "code_edit",
            &json!({ "path": "src/lib.rs", "whole_file": true, "new_text": "SECRET" }),
        );
        assert_eq!(summary["whole_file"], true);
        assert!(summary.get("new_text").is_none());
    }

    #[tokio::test]
    async fn cm08_denied_create_nested_path_leaves_no_directories_and_cm10_allows_create_whole_file() {
        let tmp = TempDirGuard::new("cm08_cm10");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();

        let approvals = Arc::new(ApprovalHub::new());
        let audit = TestAudit::new();
        let cancel = CancelSignal::new();
        let (tx, mut rx) = mpsc::channel(16);
        let mut session_reads = SessionReads::new();

        let approvals_bg = Arc::clone(&approvals);
        let responder = tokio::spawn(async move {
            let mut idx = 0usize;
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired { approval_id, .. } = ev {
                    let allow = idx > 0;
                    idx += 1;
                    approvals_bg.resolve(&approval_id, allow).unwrap();
                    if allow {
                        break;
                    }
                }
            }
        });

        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit,
            cancel: &cancel,
            tx: &tx,
            session_id: "s_cm08",
            turn_id: "t_cm08",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut session_reads,
        };

        // CM-08: Denied create=true under nested nonexistent dir must leave zero dirs created.
        let denied_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "c_deny".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "nested/sub/denied.rs",
                    "new_text": "pub fn nope() {}\n",
                    "create": true
                }),
            },
        )
        .await;
        assert!(!denied_res.ok);
        assert!(denied_res.output.contains("denied"));
        assert!(
            !repo.join("nested").exists(),
            "CM-08: denied create must not leave nested parent dirs on disk"
        );

        // CM-10 + CM-08: create=true + redundant whole_file=true succeeds after approval and creates parents.
        let ok_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "c_ok".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "nested/sub/ok.rs",
                    "new_text": "pub fn ok() {}\n",
                    "create": true,
                    "whole_file": true
                }),
            },
        )
        .await;
        assert!(ok_res.ok, "CM-10 expected ok, got: {}", ok_res.output);
        assert_eq!(
            fs::read_to_string(repo.join("nested/sub/ok.rs")).unwrap(),
            "pub fn ok() {}\n"
        );
        let _ = responder.await;
    }

    #[tokio::test]
    async fn code_edit_append_mode_appends_without_end_line() {
        // C-02 shape: append one line to a small existing file with append=true
        // and no start_line/end_line.
        let tmp = TempDirGuard::new("append_mode");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("README.md"), "line one\nline two\n").unwrap();

        let approvals = Arc::new(ApprovalHub::new());
        let audit = TestAudit::new();
        let cancel = CancelSignal::new();
        let (tx, mut rx) = mpsc::channel(16);
        let mut session_reads = SessionReads::new();
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit,
            cancel: &cancel,
            tx: &tx,
            session_id: "s_append",
            turn_id: "t_append",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut session_reads,
        };

        // Appends still require a prior read (stale-read guard applies).
        let unread = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "a0".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "README.md",
                    "append": true,
                    "new_text": "QA test"
                }),
            },
        )
        .await;
        assert!(!unread.ok);
        assert!(unread.output.contains("stale_read"));

        assert!(
            execute_code_tool(
                &mut ctx,
                &ToolCall {
                    id: "r1".into(),
                    name: "code_read".into(),
                    arguments: json!({ "path": "README.md" }),
                },
            )
            .await
            .ok
        );

        let approvals_bg = Arc::clone(&approvals);
        let responder = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired { approval_id, .. } = ev {
                    approvals_bg.resolve(&approval_id, true).unwrap();
                    break;
                }
            }
        });

        let ok_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "a1".into(),
                name: "code_edit".into(),
                arguments: json!({
                    "path": "README.md",
                    "append": true,
                    "new_text": "QA test"
                }),
            },
        )
        .await;
        assert!(
            ok_res.ok,
            "append mode should succeed, got: {}",
            ok_res.output
        );
        let _ = responder.await;
        assert_eq!(
            fs::read_to_string(repo.join("README.md")).unwrap(),
            "line one\nline two\nQA test\n"
        );
    }

    #[tokio::test]
    async fn code_run_maps_bare_check_and_run_gates_approval_and_rejects_browsers() {
        let tmp = TempDirGuard::new("code_run_bare_mapping");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n").unwrap();

        let approvals = Arc::new(ApprovalHub::new());
        let audit = TestAudit::new();
        let cancel = CancelSignal::new();
        let (tx, mut rx) = mpsc::channel(16);
        let mut session_reads = SessionReads::new();
        let mut ctx = CodeToolExecCtx {
            repo_root: &repo,
            deny_roots: &[],
            approvals: &approvals,
            audit: &audit,
            cancel: &cancel,
            tx: &tx,
            session_id: "s_map",
            turn_id: "t_map",
            owner_user_id: None,
            approval_timeout: Duration::from_secs(5),
            session_reads: &mut session_reads,
        };

        // 1. Browser / localhost launch request is rejected up front WITHOUT asking approval.
        let browser = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "b1".into(),
                name: "code_run".into(),
                arguments: json!({ "argv": ["open", "http://localhost:3000"] }),
            },
        )
        .await;
        assert!(!browser.ok);
        assert!(
            browser.output.to_ascii_lowercase().contains("browser")
                || browser.output.to_ascii_lowercase().contains("localhost"),
            "expected clear browser/localhost refusal, got: {}",
            browser.output
        );
        assert_eq!(approvals.pending_count(), 0);

        // 2. Bare "check" maps to ["cargo", "check"] and goes through ApprovalHub (deny -> executes nothing).
        let approvals_bg = Arc::clone(&approvals);
        let deny_task = tokio::spawn(async move {
            let mut seen_argvs = Vec::new();
            while let Some(ev) = rx.recv().await {
                if let CodeEvent::ApprovalRequired {
                    approval_id,
                    preview,
                    ..
                } = ev
                {
                    seen_argvs.push(preview["argv"].clone());
                    approvals_bg.resolve(&approval_id, false).unwrap();
                    if seen_argvs.len() == 2 {
                        break;
                    }
                }
            }
            seen_argvs
        });

        let check_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "c1".into(),
                name: "code_run".into(),
                arguments: json!({ "argv": ["check"] }),
            },
        )
        .await;
        assert!(!check_res.ok);
        assert!(
            check_res.output.contains("\"denied\""),
            "bare check must normalize to cargo check and reach approval hub, got: {}",
            check_res.output
        );

        // 3. Bare "run" maps to ["cargo", "run"] and goes through ApprovalHub (deny -> executes nothing).
        let run_res = execute_code_tool(
            &mut ctx,
            &ToolCall {
                id: "r1".into(),
                name: "code_run".into(),
                arguments: json!({ "argv": ["run"] }),
            },
        )
        .await;
        assert!(!run_res.ok);
        assert!(
            run_res.output.contains("\"denied\""),
            "bare run must normalize to cargo run and reach approval hub, got: {}",
            run_res.output
        );

        let seen = deny_task.await.unwrap();
        assert_eq!(seen[0], json!(["cargo", "check"]));
        assert_eq!(seen[1], json!(["cargo", "run"]));
    }

    #[test]
    fn gitignore_rules_match_basics() {
        let rules = parse_gitignore(
            "# comment\n\nignored.log\nbuild/\n*.tmp\nsrc/generated/\n!keep.log\nweird*card\n",
        );
        // Basename file rule at any depth.
        assert!(gitignore_skips_file(&rules, &[], "ignored.log"));
        assert!(gitignore_skips_file(
            &rules,
            &["sub".to_owned()],
            "ignored.log"
        ));
        assert!(!gitignore_skips_file(&rules, &[], "kept.log"));
        // Directory rule hides the dir and everything beneath it.
        assert!(gitignore_skips_dir(&rules, &[], "build"));
        assert!(gitignore_skips_dir(
            &rules,
            &["build".to_owned()],
            "out"
        ));
        assert!(!gitignore_skips_dir(&rules, &[], "src"));
        // Extension rule applies to files only.
        assert!(gitignore_skips_file(&rules, &[], "a.tmp"));
        assert!(!gitignore_skips_dir(&rules, &[], "a.tmp"));
        // Anchored rule only matches under its prefix.
        assert!(gitignore_skips_file(
            &rules,
            &["src".to_owned(), "generated".to_owned()],
            "x.txt"
        ));
        assert!(!gitignore_skips_file(&rules, &["other".to_owned()], "x.txt"));
        // Negations and unhandled globs are ignored, never crash.
        assert!(!gitignore_skips_file(&rules, &[], "keep.log"));
    }
}
