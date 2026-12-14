use crate::server::{api_error, AppState};
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sovereign_agent::code_tools::list_code_entries;
use sovereign_agent::code_tools::{
    gitignore_skips_dir, gitignore_skips_file, load_gitignore_rules,
};
use sovereign_agent::ring::now_utc_rfc3339;
use sovereign_agent::{
    effective_deny_roots, resolve_confined_dir_with_deny, run_code_turn, AgentAuditSink,
    CancelSignal, CodeEvent, CodeSessionState, CodeTurnCtx,
};
use sovereign_kb::vault::Caller;
use sovereign_llm::config::{
    DEFAULT_CODE_CONTEXT_WINDOW, MAX_CODE_CONTEXT_WINDOW, MIN_CODE_CONTEXT_WINDOW,
};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{mpsc, Mutex as TokioMutex, Notify};
use uuid::Uuid;

/// Strict 1 MB cap on queued SSE backlog bytes so a fast PTY flood never OOMs the daemon.
const SSE_BACKLOG_MAX_BYTES: usize = 1_048_576;
/// Max live PTYs per code session.
const PTY_MAX_PER_SESSION: usize = 3;
/// Max single PTY input payload bytes (64 KiB).
const PTY_INPUT_MAX_BYTES: usize = 64 * 1024;
const PTY_DEFAULT_COLS: u16 = 80;
const PTY_DEFAULT_ROWS: u16 = 24;
const PTY_MIN_COLS: u16 = 20;
const PTY_MAX_COLS: u16 = 400;
const PTY_MIN_ROWS: u16 = 5;
const PTY_MAX_ROWS: u16 = 120;

#[derive(Debug, Clone)]
pub struct WireCodeEvent {
    pub seq: u64,
    pub event: String,
    pub data: Value,
}

impl WireCodeEvent {
    fn to_sse(&self) -> Event {
        Event::default()
            .id(self.seq.to_string())
            .event(self.event.clone())
            .data(self.data.to_string())
    }
}

struct CodeSessionEntry {
    session_id: String,
    repo_root: PathBuf,
    pinned_file: Option<String>,
    owner_user_id: String,
    created_at: String,
    state: Arc<TokioMutex<CodeSessionState>>,
    active_turn: Arc<StdMutex<Option<CancelSignal>>>,
    ptys: Arc<StdMutex<HashMap<String, Arc<PtySlot>>>>,
    events: Arc<StdMutex<VecDeque<WireCodeEvent>>>,
    next_seq: AtomicU64,
    backlog_bytes: AtomicUsize,
    notify: Arc<Notify>,
}

impl CodeSessionEntry {
    fn live_pty_count(&self) -> usize {
        self.ptys
            .lock()
            .map(|g| g.values().filter(|s| !s.exited.load(Ordering::SeqCst)).count())
            .unwrap_or(0)
    }

    fn kill_all_ptys(&self) {
        let slots: Vec<Arc<PtySlot>> = self
            .ptys
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        for slot in slots {
            kill_pty_slot(&slot);
        }
        if let Ok(mut g) = self.ptys.lock() {
            g.clear();
        }
    }
}

#[cfg(windows)]
struct PtySlot {
    pty_id: String,
    shell: String,
    writer: StdMutex<Option<Box<dyn Write + Send>>>,
    master: StdMutex<Option<Box<dyn portable_pty::MasterPty + Send>>>,
    child: StdMutex<Option<Box<dyn portable_pty::Child + Send + Sync>>>,
    exited: AtomicBool,
    cols: AtomicU16,
    rows: AtomicU16,
}

#[cfg(not(windows))]
struct PtySlot {
    pty_id: String,
    shell: String,
    exited: AtomicBool,
}

#[derive(Default)]
pub struct CodeSessionStore {
    sessions: StdMutex<HashMap<String, Arc<CodeSessionEntry>>>,
}

impl CodeSessionStore {
    pub(crate) fn kill_terminals(&self) {
        if let Ok(sessions) = self.sessions.lock() {
            for session in sessions.values() {
                session.kill_all_ptys();
            }
        }
    }

    fn insert(&self, entry: CodeSessionEntry) -> Arc<CodeSessionEntry> {
        let id = entry.session_id.clone();
        let arc = Arc::new(entry);
        if let Ok(mut guard) = self.sessions.lock() {
            if let Some(old) = guard.insert(id, Arc::clone(&arc)) {
                old.kill_all_ptys();
            }
        }
        arc
    }

    fn get(&self, session_id: &str) -> Option<Arc<CodeSessionEntry>> {
        self.sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
    }

    fn list_for_user(&self, owner_user_id: &str) -> Vec<Arc<CodeSessionEntry>> {
        let mut out: Vec<Arc<CodeSessionEntry>> = self
            .sessions
            .lock()
            .ok()
            .map(|g| {
                g.values()
                    .filter(|s| s.owner_user_id == owner_user_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        out
    }
}

impl Drop for CodeSessionStore {
    fn drop(&mut self) {
        self.kill_terminals();
    }
}

struct ActiveTurnGuard {
    slot: Arc<StdMutex<Option<CancelSignal>>>,
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = None;
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/code/config", get(get_code_config))
        .route(
            "/code/sessions",
            get(get_code_sessions).post(post_code_session),
        )
        .route("/code/sessions/{id}", get(get_code_session))
        .route("/code/sessions/{id}/search", get(get_code_session_search))
        .route("/code/sessions/{id}/files", get(get_code_session_files))
        .route("/code/sessions/{id}/file", get(get_code_session_file).put(put_code_session_file))
        .route("/code/sessions/{id}/messages", post(post_code_message))
        .route("/code/sessions/{id}/events", get(get_code_events))
        .route("/code/sessions/{id}/cancel", post(post_code_cancel))
        .route("/code/sessions/{id}/pty", post(post_code_pty))
        .route("/code/sessions/{id}/pty/{pty_id}/input", post(post_code_pty_input))
        .route("/code/sessions/{id}/pty/{pty_id}/resize", post(post_code_pty_resize))
        .route("/code/sessions/{id}/pty/{pty_id}", delete(delete_code_pty))
        .layer(middleware::from_fn(require_code_admin))
}

async fn require_code_admin(req: Request<Body>, next: Next) -> Response {
    // shortcut: Code mode is workstation-admin only; add per-user allowed_roots when multi-user Code is requested
    let allowed = req
        .extensions()
        .get::<Caller>()
        .is_some_and(Caller::is_admin);
    if !allowed {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    next.run(req).await
}

fn effective_code_context_window(state: &AppState) -> u32 {
    state
        .config
        .code
        .context_window
        .unwrap_or(DEFAULT_CODE_CONTEXT_WINDOW)
        .clamp(MIN_CODE_CONTEXT_WINDOW, MAX_CODE_CONTEXT_WINDOW)
}

fn display_clean_path(path: &std::path::Path) -> String {
    let raw = path.display().to_string();
    if let Some(unc_tail) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{unc_tail}")
    } else if let Some(drive_tail) = raw.strip_prefix(r"\\?\") {
        drive_tail.to_owned()
    } else {
        raw
    }
}

fn is_drive_root(path: &std::path::Path) -> bool {
    #[cfg(windows)]
    { path.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count() == 0 && path.has_root() }
    #[cfg(not(windows))]
    { path == std::path::Path::new("/") }
}

struct ProtectedCodeRoots {
    subtree: Vec<PathBuf>,
    exact: Vec<PathBuf>,
}

fn protected_code_roots(data_dir: &std::path::Path) -> ProtectedCodeRoots {
    let mut subtree = vec![data_dir.to_path_buf()];
    let mut exact = Vec::new();
    #[cfg(windows)]
    {
        for key in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "APPDATA"] {
            if let Some(value) = std::env::var_os(key) {
                subtree.push(PathBuf::from(value));
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let profile = PathBuf::from(profile);
            subtree.push(profile.join("AppData\\LocalLow"));
            exact.push(profile.join("AppData"));
            exact.push(profile);
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            exact.push(PathBuf::from(local));
        }
    }
    ProtectedCodeRoots { subtree, exact }
}

fn canonical_cmp_path(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Read at most `cap` bytes from `path`, returning None on any I/O or UTF-8 error.
fn read_capped_text(path: &std::path::Path, cap: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(cap).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// Read-only git branch for a repo root: parses `.git/HEAD` (capped at 8 KiB),
/// follows a worktree `.git` file (`gitdir: <path>` pointer), and reports a
/// detached HEAD as its short 7-char sha. Returns None when the directory is
/// not a git repo (or anything unreadable) — never errors, never writes.
fn read_git_branch(repo_root: &std::path::Path) -> Option<String> {
    const MAX_HEAD_BYTES: u64 = 8 * 1024;
    let dotgit = repo_root.join(".git");
    let meta = std::fs::symlink_metadata(&dotgit).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let head_path = if meta.is_dir() {
        dotgit.join("HEAD")
    } else if meta.is_file() {
        let pointer = read_capped_text(&dotgit, MAX_HEAD_BYTES)?;
        let target = pointer.lines().next()?.trim();
        let dir = target.strip_prefix("gitdir:")?.trim();
        let dir = dir.trim_matches('"');
        if dir.is_empty() {
            return None;
        }
        let gitdir = std::path::Path::new(dir);
        let gitdir = if gitdir.is_absolute() {
            gitdir.to_path_buf()
        } else {
            repo_root.join(gitdir)
        };
        gitdir.join("HEAD")
    } else {
        return None;
    };
    let content = read_capped_text(&head_path, MAX_HEAD_BYTES)?;
    let line = content.lines().next()?.trim().to_owned();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix("ref:") {
        // Branch names may contain slashes (e.g. `feature/login`), so strip
        // the known `refs/heads/` prefix instead of taking the last segment.
        let r = rest.trim();
        let branch = r
            .strip_prefix("refs/heads/")
            .unwrap_or_else(|| r.rsplit('/').next().unwrap_or(r));
        let branch = branch.trim();
        if branch.is_empty() || branch == "HEAD" {
            return None;
        }
        Some(branch.to_owned())
    } else {
        // Detached HEAD: report the short 7-char sha.
        let sha: String = line.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if sha.len() >= 7 {
            Some(sha[..7].to_owned())
        } else if line.len() >= 7 {
            Some(line[..7].to_owned())
        } else {
            None
        }
    }
}

fn same_or_under_root(candidate: &std::path::Path, root: &std::path::Path, allow_children: bool) -> bool {
    let root = canonical_cmp_path(root);
    if cfg!(windows) {
        let cand_s = candidate.to_string_lossy().replace('/', "\\");
        let root_s = root.to_string_lossy().replace('/', "\\");
        let root_trimmed = root_s.trim_end_matches('\\');
        if cand_s.trim_end_matches('\\').eq_ignore_ascii_case(root_trimmed) {
            return true;
        }
        if !allow_children {
            return false;
        }
        cand_s
            .to_lowercase()
            .starts_with(&format!("{}\\", root_trimmed.to_lowercase()))
    } else if allow_children {
        candidate == root || candidate.starts_with(&root)
    } else {
        candidate == root
    }
}

fn is_protected_code_path(path: &std::path::Path, roots: &ProtectedCodeRoots) -> bool {
    let candidate = canonical_cmp_path(path);
    roots
        .subtree
        .iter()
        .any(|root| same_or_under_root(&candidate, root, true))
        || roots
            .exact
            .iter()
            .any(|root| same_or_under_root(&candidate, root, false))
}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) {
    let _ = Command::new("kill").args(["-TERM", "--", &format!("-{pid}")]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(not(any(windows, unix)))]
fn kill_process_tree(_pid: u32) {}

fn kill_pty_slot(slot: &Arc<PtySlot>) {
    slot.exited.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    {
        let pid = slot.child.lock().ok().and_then(|g| g.as_ref().and_then(|c| c.process_id()));
        if let Some(pid) = pid {
            kill_process_tree(pid);
        }
        if let Ok(mut g) = slot.child.lock() {
            if let Some(mut child) = g.take() {
                let _ = child.kill();
            }
        }
        if let Ok(mut g) = slot.master.lock() {
            g.take();
        }
        if let Ok(mut g) = slot.writer.lock() {
            g.take();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = slot;
    }
}

fn probe_in_path(exe: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&paths) {
            let cand = Path::new(&p).join(exe);
            if cand.is_file() {
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
fn resolve_pty_shell() -> String {
    if probe_in_path("pwsh.exe") {
        "pwsh.exe".to_owned()
    } else {
        "powershell.exe".to_owned()
    }
}

#[cfg(not(windows))]
fn resolve_pty_shell() -> String {
    if probe_in_path("bash") {
        "bash".to_owned()
    } else {
        "sh".to_owned()
    }
}

const PTY_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "SystemRoot",
    "USERPROFILE",
    "TEMP",
    "TMP",
    "HOME",
    "LANG",
    "COMSPEC",
    "PATHEXT",
];

#[cfg(windows)]
fn apply_pty_env_scrub(cmd: &mut portable_pty::CommandBuilder) {
    cmd.env_clear();
    for key in PTY_ENV_ALLOWLIST {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
}

fn clamp_pty_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(PTY_MIN_COLS, PTY_MAX_COLS), rows.clamp(PTY_MIN_ROWS, PTY_MAX_ROWS))
}

/// Drain as much valid UTF-8 as possible from `carry`, leaving only a trailing
/// incomplete multi-byte sequence (if any) for the next read. Invalid bytes are
/// replaced with U+FFFD so ANSI/multi-byte glyphs are never corrupted.
fn drain_valid_utf8(carry: &mut Vec<u8>) -> String {
    let mut out = String::new();
    let mut consumed: usize = 0;
    let mut i: usize = 0;
    while i < carry.len() {
        match std::str::from_utf8(&carry[i..]) {
            Ok(s) => {
                out.push_str(s);
                consumed = carry.len();
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    if let Ok(s) = std::str::from_utf8(&carry[i..i + valid]) {
                        out.push_str(s);
                    } else {
                        out.push('\u{FFFD}');
                    }
                    i += valid;
                    if let Some(len) = e.error_len() {
                        out.push('\u{FFFD}');
                        i += len;
                    } else {
                        consumed = i;
                        break;
                    }
                } else if let Some(len) = e.error_len() {
                    out.push('\u{FFFD}');
                    i += len;
                } else {
                    consumed = i;
                    break;
                }
            }
        }
    }
    if consumed > 0 {
        carry.drain(..consumed.min(carry.len()));
    }
    out
}

#[cfg(windows)]
fn spawn_pty_reader_thread(
    session: Arc<CodeSessionEntry>,
    slot: Arc<PtySlot>,
    mut reader: Box<dyn Read + Send>,
    audit: Arc<crate::audit::AuditStore>,
) {
    let pty_id = slot.pty_id.clone();
    let shell = slot.shell.clone();
    std::thread::spawn(move || {
        let mut carry: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // Answer PSReadLine / conhost cursor-position queries (ESC[6n)
                    // so interactive shells never block waiting for a terminal reply.
                    // Each query expects ESC[{row};{col}R back on the input channel.
                    let mut dsr_reports: usize = 0;
                    let mut i = 0;
                    while i + 2 < n + 1 {
                        if i + 3 <= n && buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'6' && buf[i + 3] == b'n' {
                            dsr_reports += 1;
                            i += 4;
                        } else {
                            i += 1;
                        }
                    }
                    if dsr_reports > 0 {
                        let rows = slot.rows.load(Ordering::SeqCst).max(1);
                        let reply = format!("\x1b[{rows};1R");
                        for _ in 0..dsr_reports {
                            if let Ok(mut g) = slot.writer.lock() {
                                if let Some(w) = g.as_mut() {
                                    let _ = w.write_all(reply.as_bytes());
                                    let _ = w.flush();
                                }
                            }
                        }
                    }
                    carry.extend_from_slice(&buf[..n]);
                    let text = drain_valid_utf8(&mut carry);
                    if !text.is_empty() {
                        append_wire_event_data(
                            &session,
                            "code.pty.output",
                            json!({ "pty_id": pty_id, "data": text }),
                        );
                    }
                }
                Err(_) => break,
            }
        }
        if !carry.is_empty() {
            let tail = String::from_utf8_lossy(&carry).into_owned();
            if !tail.is_empty() {
                append_wire_event_data(
                    &session,
                    "code.pty.output",
                    json!({ "pty_id": pty_id, "data": tail }),
                );
            }
            carry.clear();
        }
        let exit_code: Option<i32> = slot
            .child
            .lock()
            .ok()
            .and_then(|mut g| g.as_mut().map(|c| c.wait()))
            .and_then(|r| r.ok())
            .map(|st| st.exit_code() as i32);
        slot.exited.store(true, Ordering::SeqCst);
        append_wire_event_data(
            &session,
            "code.pty.exit",
            json!({ "pty_id": pty_id, "exit_code": exit_code }),
        );
        let _ = audit.append(json!({
            "kind": "code_pty_exit",
            "session_id": session.session_id,
            "pty_id": pty_id,
            "shell": shell,
            "exit_code": exit_code,
        }));
    });
}

#[derive(Debug, Deserialize)]
struct PtyOpenBody {
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

async fn post_code_pty(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    body: Option<Json<PtyOpenBody>>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}"));
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user");
    }
    let (req_cols, req_rows) = match body {
        Some(Json(b)) => (b.cols, b.rows),
        None => (None, None),
    };
    let (cols, rows) = clamp_pty_size(
        req_cols.unwrap_or(PTY_DEFAULT_COLS),
        req_rows.unwrap_or(PTY_DEFAULT_ROWS),
    );
    if session.live_pty_count() >= PTY_MAX_PER_SESSION {
        return api_error(
            StatusCode::CONFLICT,
            "pty_limit_reached: max 3 terminals per session",
        );
    }
    #[cfg(not(windows))]
    {
        let _ = (cols, rows);
        return api_error(
            StatusCode::NOT_IMPLEMENTED,
            "pty_not_supported: interactive PTY requires Windows in this build",
        );
    }
    #[cfg(windows)]
    {
        let shell = resolve_pty_shell();
        let pty_id = format!("pty_{}", Uuid::new_v4().simple());
        let repo_root = session.repo_root.clone();
        let pty_system = portable_pty::native_pty_system();
        let pair = match pty_system.openpty(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            Ok(p) => p,
            Err(e) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty open failed: {e}"));
            }
        };
        let mut cmd = portable_pty::CommandBuilder::new(shell.clone());
        cmd.cwd(display_clean_path(&repo_root));
        apply_pty_env_scrub(&mut cmd);
        let child = match pair.slave.spawn_command(cmd) {
            Ok(c) => c,
            Err(e) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty spawn failed: {e}"));
            }
        };
        let reader = match pair.master.try_clone_reader() {
            Ok(r) => r,
            Err(e) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty reader failed: {e}"));
            }
        };
        let writer = match pair.master.take_writer() {
            Ok(w) => w,
            Err(e) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty writer failed: {e}"));
            }
        };
        let slot = Arc::new(PtySlot {
            pty_id: pty_id.clone(),
            shell: shell.clone(),
            writer: StdMutex::new(Some(writer)),
            master: StdMutex::new(Some(pair.master)),
            child: StdMutex::new(Some(child)),
            exited: AtomicBool::new(false),
            cols: AtomicU16::new(cols),
            rows: AtomicU16::new(rows),
        });
        if let Ok(mut g) = session.ptys.lock() {
            g.insert(pty_id.clone(), Arc::clone(&slot));
        }
        spawn_pty_reader_thread(Arc::clone(&session), Arc::clone(&slot), reader, Arc::clone(&state.audit));
        let _ = state.audit.append(json!({
            "kind": "code_pty_open",
            "session_id": session_id,
            "pty_id": pty_id,
            "shell": shell,
        }));
        Json(json!({ "pty_id": pty_id, "shell": shell, "cols": cols, "rows": rows })).into_response()
    }
}

#[derive(Debug, Deserialize)]
struct PtyInputBody {
    data: String,
}

async fn post_code_pty_input(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath((session_id, pty_id)): AxumPath<(String, String)>,
    Json(body): Json<PtyInputBody>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}"));
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user");
    }
    if body.data.len() > PTY_INPUT_MAX_BYTES {
        return api_error(StatusCode::BAD_REQUEST, "pty input exceeds 64 KiB limit");
    }
    let slot = session
        .ptys
        .lock()
        .ok()
        .and_then(|g| g.get(&pty_id).cloned());
    let Some(slot) = slot else {
        return api_error(StatusCode::NOT_FOUND, format!("pty_not_found: {pty_id}"));
    };
    if slot.exited.load(Ordering::SeqCst) {
        return api_error(StatusCode::GONE, format!("pty_exited: {pty_id}"));
    }
    #[cfg(not(windows))]
    {
        let _ = &slot;
        return api_error(StatusCode::NOT_IMPLEMENTED, "pty_not_supported");
    }
    #[cfg(windows)]
    {
        let mut guard = match slot.writer.lock() {
            Ok(g) => g,
            Err(_) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, "pty writer mutex poisoned");
            }
        };
        let Some(writer) = guard.as_mut() else {
            return api_error(StatusCode::GONE, format!("pty_exited: {pty_id}"));
        };
        if let Err(e) = writer.write_all(body.data.as_bytes()).and_then(|()| writer.flush()) {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty write failed: {e}"));
        }
        Json(json!({ "ok": true })).into_response()
    }
}

#[derive(Debug, Deserialize)]
struct PtyResizeBody {
    cols: u16,
    rows: u16,
}

async fn post_code_pty_resize(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath((session_id, pty_id)): AxumPath<(String, String)>,
    Json(body): Json<PtyResizeBody>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}"));
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user");
    }
    let slot = session
        .ptys
        .lock()
        .ok()
        .and_then(|g| g.get(&pty_id).cloned());
    let Some(slot) = slot else {
        return api_error(StatusCode::NOT_FOUND, format!("pty_not_found: {pty_id}"));
    };
    if slot.exited.load(Ordering::SeqCst) {
        return api_error(StatusCode::GONE, format!("pty_exited: {pty_id}"));
    }
    let (cols, rows) = clamp_pty_size(body.cols, body.rows);
    #[cfg(not(windows))]
    {
        let _ = &slot;
        let _ = (cols, rows);
        return api_error(StatusCode::NOT_IMPLEMENTED, "pty_not_supported");
    }
    #[cfg(windows)]
    {
        let guard = match slot.master.lock() {
            Ok(g) => g,
            Err(_) => {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, "pty master mutex poisoned");
            }
        };
        let Some(master) = guard.as_ref() else {
            return api_error(StatusCode::GONE, format!("pty_exited: {pty_id}"));
        };
        if let Err(e) = master.resize(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("pty resize failed: {e}"));
        }
        slot.cols.store(cols, Ordering::SeqCst);
        slot.rows.store(rows, Ordering::SeqCst);
        Json(json!({ "ok": true, "cols": cols, "rows": rows })).into_response()
    }
}

async fn delete_code_pty(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath((session_id, pty_id)): AxumPath<(String, String)>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}"));
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user");
    }
    let slot = session
        .ptys
        .lock()
        .ok()
        .and_then(|mut g| g.remove(&pty_id));
    let Some(slot) = slot else {
        return api_error(StatusCode::NOT_FOUND, format!("pty_not_found: {pty_id}"));
    };
    kill_pty_slot(&slot);
    let _ = state.audit.append(json!({
        "kind": "code_pty_close",
        "session_id": session_id,
        "pty_id": pty_id,
    }));
    Json(json!({ "closed": true })).into_response()
}

async fn get_code_config(State(state): State<AppState>) -> Response {
    let repo_root = state
        .config
        .code
        .repo_root
        .as_ref()
        .map(|p| display_clean_path(p))
        .or_else(|| {
            if state.config.code.enabled {
                Some(display_clean_path(&state.config.workspace_root))
            } else {
                None
            }
        });
    Json(json!({
        "enabled": state.config.code.enabled,
        "repo_root": repo_root,
        "context_window": effective_code_context_window(&state),
    }))
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct CreateCodeSessionBody {
    #[serde(default, alias = "repo_root")]
    workspace: Option<String>,
}

async fn post_code_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    if state.gpu.is_none() {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "llm_unavailable: Local LLM runtime is not configured in sovereign.toml",
        );
    }

    let body = if raw_body.iter().all(|b| b.is_ascii_whitespace()) {
        CreateCodeSessionBody::default()
    } else {
        match serde_json::from_slice::<CreateCodeSessionBody>(&raw_body) {
            Ok(b) => b,
            Err(err) => {
                return api_error(StatusCode::BAD_REQUEST, format!("invalid_json: {err}"));
            }
        }
    };

    let requested_root = body
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // A present-but-blank workspace is rejected outright (only an omitted key
    // falls back to the default root below).
    if body.workspace.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return api_error(StatusCode::BAD_REQUEST, "workspace must not be blank");
    }

    // A relative workspace is only ever a traversal attempt: absolute paths are
    // required so the picked root can never be silently re-rooted or doubled.
    // (`..`-shaped input keeps flowing into the confined resolver so it stays 403.)
    if let Some(raw) = requested_root.as_deref() {
        let raw_path = std::path::Path::new(raw);
        if raw_path.is_relative()
            && !raw_path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return api_error(StatusCode::BAD_REQUEST, "workspace must be an absolute path");
        }
    }

    let ws_root = state.config.workspace_root.clone();
    let cfg_root = state.config.code.repo_root.clone();
    let deny_roots = state.tool_deps.deny_roots.clone();
    let data_dir = state.config.data_dir.clone();

    let resolved = tokio::task::spawn_blocking(move || {
        let missing_relative_escape = requested_root.as_deref().is_some_and(|raw| {
            let path = std::path::Path::new(raw);
            path.is_relative() && path.components().any(|component| component == std::path::Component::ParentDir)
        });
        // An omitted workspace means the configured default root (or, when no
        // repo_root is configured, the workspace root itself) — never the
        // workspace root joined with another segment.
        let candidate = requested_root
            .map(PathBuf::from)
            .unwrap_or_else(|| cfg_root.unwrap_or_else(|| ws_root.clone()));
        let candidate = if candidate.is_absolute() { candidate } else { ws_root.join(candidate) };
        let protected = protected_code_roots(&data_dir);
        if is_drive_root(&candidate) || is_protected_code_path(&candidate, &protected) {
            return Err(sovereign_types::SovereignError::PolicyDenied("refusing protected system or MAOS data directory".into()));
        }
        let metadata = std::fs::symlink_metadata(&candidate).map_err(|e| {
            if missing_relative_escape && e.kind() == std::io::ErrorKind::NotFound {
                return sovereign_types::SovereignError::PolicyDenied("relative workspace escapes the selected root".into());
            }
            sovereign_types::SovereignError::InvalidInput(format!("cannot access workspace '{}': {e}", candidate.display()))
        })?;
        let (resolved_dir, pinned_file) = if metadata.is_file() {
            let parent = candidate.parent().ok_or_else(|| sovereign_types::SovereignError::InvalidInput("picked file has no parent directory".into()))?;
            let name = candidate.file_name().ok_or_else(|| sovereign_types::SovereignError::InvalidInput("picked file has no filename".into()))?;
            let parent = std::fs::canonicalize(parent).map_err(|e| sovereign_types::SovereignError::InvalidInput(format!("cannot access file parent: {e}")))?;
            let _ = sovereign_agent::resolve_confined_read_with_deny(&parent, &deny_roots, &name.to_string_lossy())?;
            (parent, Some(name.to_string_lossy().into_owned()))
        } else {
            let parent = candidate.parent().ok_or_else(|| sovereign_types::SovereignError::InvalidInput("picked folder has no parent directory".into()))?;
            let name = candidate.file_name().ok_or_else(|| sovereign_types::SovereignError::InvalidInput("picked folder has no name".into()))?;
            let parent = std::fs::canonicalize(parent).map_err(|e| sovereign_types::SovereignError::InvalidInput(format!("cannot access folder parent: {e}")))?;
            let dir = resolve_confined_dir_with_deny(&parent, &deny_roots, &name.to_string_lossy())?;
            (dir, None)
        };
        if is_protected_code_path(&resolved_dir, &protected) || pinned_file.as_ref().is_some_and(|f| is_protected_code_path(&resolved_dir.join(f), &protected)) {
            return Err(sovereign_types::SovereignError::PolicyDenied("refusing protected system or MAOS data directory".into()));
        }
        let effective_deny = effective_deny_roots(&resolved_dir, &deny_roots);
        let resolved_dir = resolve_confined_dir_with_deny(&resolved_dir, &effective_deny, ".")?;
        Ok::<_, sovereign_types::SovereignError>((resolved_dir, pinned_file))
    })
    .await;

    let (repo_root, pinned_file) = match resolved {
        Ok(Ok(result)) => result,
        Ok(Err(err)) => {
            let status = match err {
                sovereign_types::SovereignError::PolicyDenied(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_REQUEST,
            };
            return api_error(status, err.to_string());
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("repo_root resolution failed: {err}"),
            );
        }
    };

    let session_id = format!("cs_{}", Uuid::new_v4().simple());
    let created_at = now_utc_rfc3339();
    let repo_display = display_clean_path(&repo_root);
    let git_branch = read_git_branch(&repo_root);
    state.code_sessions.insert(CodeSessionEntry {
        session_id: session_id.clone(),
        repo_root,
        pinned_file: pinned_file.clone(),
        owner_user_id: caller.user_id,
        created_at: created_at.clone(),
        state: Arc::new(TokioMutex::new(CodeSessionState::default())),
        active_turn: Arc::new(StdMutex::new(None)),
        ptys: Arc::new(StdMutex::new(HashMap::new())),
        events: Arc::new(StdMutex::new(VecDeque::new())),
        next_seq: AtomicU64::new(1),
        backlog_bytes: AtomicUsize::new(0),
        notify: Arc::new(Notify::new()),
    });

    Json(json!({
        "session_id": session_id,
        "repo_root": repo_display,
        "pinned_file": pinned_file,
        "created_at": created_at,
        "git_branch": git_branch,
    }))
    .into_response()
}

async fn get_code_sessions(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let sessions: Vec<Value> = state
        .code_sessions
        .list_for_user(&caller.user_id)
        .into_iter()
        .map(|s| {
            let active = s.active_turn.lock().map(|g| g.is_some()).unwrap_or(false);
            json!({
                "session_id": s.session_id,
                "repo_root": display_clean_path(&s.repo_root),
                "pinned_file": s.pinned_file,
                "created_at": s.created_at,
                "active": active,
            })
        })
        .collect();
    Json(json!({ "sessions": sessions })).into_response()
}

#[derive(Debug, Deserialize)]
struct CodeSearchQuery {
    q: Option<String>,
    #[serde(default)]
    case_sensitive: Option<bool>,
}

const CODE_SEARCH_MAX_FILES: usize = 200;
const CODE_SEARCH_MAX_MATCHES: usize = 500;
const CODE_SEARCH_MAX_BYTES: u64 = 2 * 1024 * 1024;
const CODE_SEARCH_WALL_CLOCK: Duration = Duration::from_secs(3);
const CODE_SEARCH_TEXT_CAP: usize = 2000;

struct CodeSearchOutput {
    matches: Vec<Value>,
    truncated: bool,
}

#[allow(clippy::too_many_arguments)]
fn search_code_in_repo(
    repo_root: &Path,
    deny: &[PathBuf],
    needle: &str,
    case_sensitive: bool,
) -> CodeSearchOutput {
    let mut matches = Vec::new();
    let mut truncated = false;
    let deadline = std::time::Instant::now() + CODE_SEARCH_WALL_CLOCK;

    let canon_deny: Vec<PathBuf> = deny.iter().map(|d| canonical_cmp_path(d)).collect();
    let under_deny = |p: &Path| {
        let c = canonical_cmp_path(p);
        canon_deny.iter().any(|d| c.starts_with(d))
    };

    let rules = load_gitignore_rules(repo_root);

    let folded = if case_sensitive {
        None
    } else {
        Some(needle.to_lowercase())
    };

    // Stack of (absolute canonical dir, relative parts).
    let mut stack: Vec<(PathBuf, Vec<String>)> = vec![(repo_root.to_path_buf(), Vec::new())];
    let mut examined_files: usize = 0;

    'walk: while let Some((dir_abs, rel_parts)) = stack.pop() {
        if std::time::Instant::now() > deadline {
            truncated = true;
            break;
        }
        let mut children: Vec<_> = match std::fs::read_dir(&dir_abs) {
            Ok(rd) => rd.flatten().collect(),
            Err(_) => continue,
        };
        children.sort_by_key(|e| e.file_name());
        let mut subdirs: Vec<(PathBuf, Vec<String>)> = Vec::new();
        for entry in children {
            if matches.len() >= CODE_SEARCH_MAX_MATCHES {
                truncated = true;
                break 'walk;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || under_deny(&path) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                if matches!(name.as_str(), ".git" | "target" | "node_modules")
                    || gitignore_skips_dir(&rules, &rel_parts, &name)
                {
                    continue;
                }
                let mut child_rel = rel_parts.clone();
                child_rel.push(name.clone());
                subdirs.push((path, child_rel));
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if gitignore_skips_file(&rules, &rel_parts, &name) {
                continue;
            }
            examined_files += 1;
            if examined_files > CODE_SEARCH_MAX_FILES {
                truncated = true;
                break 'walk;
            }
            if std::time::Instant::now() > deadline {
                truncated = true;
                break 'walk;
            }
            if meta.len() > CODE_SEARCH_MAX_BYTES {
                continue;
            }
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            let mut bytes = Vec::new();
            if file
                .take(CODE_SEARCH_MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            if bytes.len() as u64 > CODE_SEARCH_MAX_BYTES || bytes.contains(&0) {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let mut display_rel = String::new();
            for (i, part) in rel_parts.iter().enumerate() {
                if i > 0 {
                    display_rel.push('/');
                }
                display_rel.push_str(part);
            }
            if !display_rel.is_empty() {
                display_rel.push('/');
            }
            display_rel.push_str(&name);
            for (idx, line) in text.split('\n').enumerate() {
                if matches.len() >= CODE_SEARCH_MAX_MATCHES {
                    truncated = true;
                    break 'walk;
                }
                let line_text = line.strip_suffix('\r').unwrap_or(line);
                let hay = if case_sensitive {
                    line_text.to_owned()
                } else {
                    line_text.to_lowercase()
                };
                let query = folded.as_deref().unwrap_or(needle);
                let mut start = 0;
                while let Some(pos) = hay[start..].find(query) {
                    let byte_idx = start + pos;
                    let shown: String = line_text.chars().take(CODE_SEARCH_TEXT_CAP).collect();
                    matches.push(json!({
                        "path": display_rel,
                        "line": idx + 1,
                        "column": byte_idx + 1,
                        "text": shown,
                    }));
                    if matches.len() >= CODE_SEARCH_MAX_MATCHES {
                        truncated = true;
                        break 'walk;
                    }
                    start = byte_idx + query.len().max(1);
                    if start > hay.len() {
                        break;
                    }
                }
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    CodeSearchOutput { matches, truncated }
}

async fn get_code_session_search(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CodeSearchQuery>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }
    let needle = query.q.as_deref().map(str::trim).unwrap_or("");
    if needle.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "search query must not be empty");
    }
    let case_sensitive = query.case_sensitive.unwrap_or(false);
    let repo_root = session.repo_root.clone();
    let base_deny = state.tool_deps.deny_roots.clone();
    let needle_owned = needle.to_owned();
    let searched = tokio::task::spawn_blocking(move || {
        // Re-validate the session root through the same confined resolver
        // used everywhere else before walking it.
        let deny = effective_deny_roots(&repo_root, &base_deny);
        let canon_root = match resolve_confined_dir_with_deny(&repo_root, &deny, ".") {
            Ok(root) => root,
            Err(err) => {
                return Err(err);
            }
        };
        Ok(search_code_in_repo(&canon_root, &deny, &needle_owned, case_sensitive))
    })
    .await;
    match searched {
        Ok(Ok(result)) => Json(json!({
            "matches": result.matches,
            "truncated": result.truncated,
        }))
        .into_response(),
        Ok(Err(err)) => {
            let status = match err {
                sovereign_types::SovereignError::PolicyDenied(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_REQUEST,
            };
            api_error(status, err.to_string())
        }
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("code search failed: {err}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct CodeFilesQuery {
    path: Option<String>,
    depth: Option<usize>,
}

async fn get_code_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }
    Json(json!({
        "session_id": session.session_id,
        "repo_root": display_clean_path(&session.repo_root),
        "pinned_file": session.pinned_file,
        "created_at": session.created_at,
        "git_branch": read_git_branch(&session.repo_root),
    }))
    .into_response()
}

async fn get_code_session_files(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CodeFilesQuery>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let repo_root = session.repo_root.clone();
    let base_deny = state.tool_deps.deny_roots.clone();
    let rel_dir = query.path.clone();
    let depth = query.depth.unwrap_or(3).clamp(1, 3);
    let listed = match tokio::task::spawn_blocking(move || {
        let deny = effective_deny_roots(&repo_root, &base_deny);
        list_code_entries(&repo_root, &deny, rel_dir.as_deref(), depth)
    })
    .await
    {
        Ok(Ok(l)) => l,
        Ok(Err(err)) => {
            let status = match err {
                sovereign_types::SovereignError::PolicyDenied(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_REQUEST,
            };
            return api_error(status, err.to_string());
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("code file listing failed: {err}"),
            );
        }
    };

    let files: Vec<String> = listed
        .entries
        .iter()
        .filter(|e| !e.ends_with('/'))
        .cloned()
        .collect();
    let count = files.len();
    Json(json!({
        "session_id": session.session_id,
        "repo_root": display_clean_path(&session.repo_root),
        "path": listed.path,
        "files": files,
        "entries": listed.entries,
        "count": count,
        "truncated": listed.truncated,
    }))
    .into_response()
}

const CODE_EDITOR_MAX_BYTES: usize = 2 * 1024 * 1024;

async fn get_code_session_file(
    State(state): State<AppState>, Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>, Query(query): Query<CodeFilesQuery>,
) -> Response {
    if !state.config.code.enabled { return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled"); }
    let Some(path) = query.path.as_deref().filter(|p| !p.trim().is_empty()) else {
        return api_error(StatusCode::BAD_REQUEST, "file path is required");
    };
    let Some(session) = state.code_sessions.get(&session_id) else { return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}")); };
    if session.owner_user_id != caller.user_id && !caller.is_admin() { return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user"); }
    let deny = effective_deny_roots(&session.repo_root, &state.tool_deps.deny_roots);
    let file = match sovereign_agent::resolve_confined_read_with_deny(&session.repo_root, &deny, path) {
        Ok(path) => path,
        Err(err) => return api_error(if matches!(err, sovereign_types::SovereignError::PolicyDenied(_)) { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST }, err.to_string()),
    };
    let source = match std::fs::File::open(file) { Ok(file) => file, Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("cannot read file: {err}")) };
    match source.metadata() { Ok(meta) if meta.len() > CODE_EDITOR_MAX_BYTES as u64 => return api_error(StatusCode::PAYLOAD_TOO_LARGE, "file exceeds 2 MB editor limit"), Ok(_) => {}, Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("cannot stat file: {err}")) }
    let mut bytes = Vec::new();
    if let Err(err) = source.take((CODE_EDITOR_MAX_BYTES + 1) as u64).read_to_end(&mut bytes) { return api_error(StatusCode::BAD_REQUEST, format!("cannot read file: {err}")); }
    if bytes.len() > CODE_EDITOR_MAX_BYTES { return api_error(StatusCode::PAYLOAD_TOO_LARGE, "file exceeds 2 MB editor limit"); }
    let content = match String::from_utf8(bytes.clone()) { Ok(text) if !bytes.contains(&0) => text, _ => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "file is binary or not valid UTF-8") };
    Json(json!({ "path": path, "content": content, "sha256": sovereign_agent::code_tools::sha256_hex(&bytes), "size": bytes.len() })).into_response()
}

#[derive(Debug, Deserialize)]
struct SaveCodeFileBody { path: String, content: String, base_sha256: Option<String> }

async fn put_code_session_file(
    State(state): State<AppState>, Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>, Json(body): Json<SaveCodeFileBody>,
) -> Response {
    if !state.config.code.enabled { return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled"); }
    let Some(session) = state.code_sessions.get(&session_id) else { return api_error(StatusCode::NOT_FOUND, format!("session_not_found: {session_id}")); };
    if session.owner_user_id != caller.user_id && !caller.is_admin() { return api_error(StatusCode::FORBIDDEN, "forbidden: code session belongs to another user"); }
    let bytes = body.content.as_bytes();
    if bytes.len() > CODE_EDITOR_MAX_BYTES { return api_error(StatusCode::PAYLOAD_TOO_LARGE, "file exceeds 2 MB editor limit"); }
    if bytes.contains(&0) { return api_error(StatusCode::UNPROCESSABLE_ENTITY, "binary file content is not supported"); }
    let active_turn = match session.active_turn.lock() {
        Ok(guard) if guard.is_none() => guard,
        Ok(_) => return api_error(StatusCode::CONFLICT, "turn_active: cannot save while a Code turn is active"),
        Err(_) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "active turn mutex poisoned"),
    };
    let deny = effective_deny_roots(&session.repo_root, &state.tool_deps.deny_roots);
    let target = match sovereign_agent::resolve_confined_write_with_deny(&session.repo_root, &deny, &body.path) {
        Ok(path) => path,
        Err(err) => return api_error(if matches!(err, sovereign_types::SovereignError::PolicyDenied(_)) { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST }, err.to_string()),
    };
    let current = match std::fs::read(&target) {
        Ok(current) => Some(sovereign_agent::code_tools::sha256_hex(&current)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("cannot read current file: {err}")),
    };
    if current != body.base_sha256 { return api_error(StatusCode::CONFLICT, "file changed on disk"); }
    // shortcut: editor saves use atomic replacement; undo needs the code_edit journal and is separate.
    let tmp = target.with_extension(format!("{}.{}.tmp", target.extension().and_then(|s| s.to_str()).unwrap_or("file"), Uuid::new_v4().simple()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &target)
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("atomic file save failed: {err}"));
    }
    let sha_after = sovereign_agent::code_tools::sha256_hex(bytes);
    let _ = state.audit.append(json!({ "kind": "code_editor_save", "path": body.path, "sha_before": current, "sha_after": sha_after }));
    drop(active_turn);
    Json(json!({ "ok": true, "path": body.path, "sha256": sha_after, "size": bytes.len() })).into_response()
}

#[derive(Debug, Deserialize)]
struct CodeMessageBody {
    #[serde(alias = "message")]
    prompt: String,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    enable_thinking: bool,
}

async fn post_code_message(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<CodeMessageBody>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(llm) = state.gpu.clone() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "llm_unavailable: Local LLM runtime is not configured in sovereign.toml",
        );
    };
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let message = body.prompt.trim().to_owned();
    if message.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "code message must not be empty");
    }

    let requested_model_id = body
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref mid) = requested_model_id {
        if !llm.configured_models().iter().any(|m| m.id == *mid) {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("model_not_found: model '{mid}' is not configured in sovereign.toml"),
            );
        }
    }
    let enable_thinking = body.enable_thinking;

    let cancel = CancelSignal::new();
    {
        let Ok(mut active_guard) = session.active_turn.lock() else {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "active turn mutex poisoned",
            );
        };
        if active_guard.is_some() {
            return api_error(
                StatusCode::CONFLICT,
                "turn_active: a turn is already active on this session",
            );
        }
        *active_guard = Some(cancel.clone());
    }
    let active_guard = ActiveTurnGuard {
        slot: Arc::clone(&session.active_turn),
    };

    let turn_id = format!("ct_{}", Uuid::new_v4().simple());
    let (raw_tx, mut raw_rx) = mpsc::channel::<CodeEvent>(128);
    let (wire_tx, wire_rx) = mpsc::unbounded_channel::<WireCodeEvent>();
    let user_message_event = append_wire_event_data(
        &session,
        "code.user.message",
        json!({
            "turn_id": turn_id.clone(),
            "role": "user",
            "text": body.prompt,
        }),
    );
    let _ = wire_tx.send(user_message_event);

    let session_for_loop = Arc::clone(&session);
    let deny_roots = state.tool_deps.deny_roots.clone();
    let approvals = Arc::clone(&state.approvals);
    let audit = Arc::clone(&state.audit);
    let code_ctx_window = effective_code_context_window(&state) as usize;
    let approval_timeout = state.approval_timeout;
    let owner_user_id = Some(caller.user_id);
    let turn_id_for_loop = turn_id.clone();

    let session_for_fwd = Arc::clone(&session);
    let forwarder = tokio::spawn(async move {
        while let Some(ev) = raw_rx.recv().await {
            let wire = append_wire_event(&session_for_fwd, ev);
            let _ = wire_tx.send(wire);
        }
    });

    tokio::spawn(async move {
        let _active = active_guard;
        let mut session_state = session_for_loop.state.lock().await;
        session_state.model_id = requested_model_id;
        session_state.enable_thinking = enable_thinking;
        let res = run_code_turn(
            CodeTurnCtx {
                llm,
                repo_root: session_for_loop.repo_root.clone(),
                deny_roots,
                approvals,
                audit: audit.as_ref() as &dyn AgentAuditSink,
                cancel,
                tx: raw_tx.clone(),
                session_id: session_for_loop.session_id.clone(),
                turn_id: turn_id_for_loop.clone(),
                owner_user_id,
                code_context_window: code_ctx_window,
                approval_timeout,
                session: &mut session_state,
            },
            &message,
        )
        .await;
        if let Err(err) = res {
            // Ensure callers receive a terminal error if `run_code_turn` returned before emitting one.
            let already_errored = session_for_loop
                .events
                .lock()
                .ok()
                .and_then(|g| g.back().map(|e| e.event == "code.turn.completed"))
                .unwrap_or(false);
            if !already_errored {
                let _ = raw_tx
                    .send(CodeEvent::Error {
                        turn_id: Some(turn_id_for_loop.clone()),
                        code: "code_turn_error".to_owned(),
                        message: err.to_string(),
                    })
                    .await;
                let _ = raw_tx
                    .send(CodeEvent::TurnCompleted {
                        turn_id: turn_id_for_loop,
                        tool_calls: 0,
                        status: "error".to_owned(),
                        model: None,
                    })
                    .await;
            }
        }
        drop(raw_tx);
        let _ = forwarder.await;
    });

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(wire_rx, |mut rx| async move {
        rx.recv().await.map(|wire| (Ok::<_, Infallible>(wire.to_sse()), rx))
    }));
    Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

fn append_wire_event(session: &CodeSessionEntry, ev: CodeEvent) -> WireCodeEvent {
    let event_name = ev.event_name().to_owned();
    let data_map = match serde_json::to_value(&ev) {
        Ok(Value::Object(mut top)) => match top.remove("data") {
            Some(Value::Object(inner)) => inner,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    append_wire_event_data(session, &event_name, Value::Object(data_map))
}

fn append_wire_event_data(
    session: &CodeSessionEntry,
    event_name: &str,
    data: Value,
) -> WireCodeEvent {
    let mut data_map = data.as_object().cloned().unwrap_or_default();
    let wire = {
        let mut guard = session.events.lock().unwrap_or_else(|e| e.into_inner());
        let seq = session.next_seq.fetch_add(1, Ordering::SeqCst);
        data_map.insert("seq".to_owned(), json!(seq));
        data_map.insert("session_id".to_owned(), json!(session.session_id));
        let wire = WireCodeEvent {
            seq,
            event: event_name.to_owned(),
            data: Value::Object(data_map),
        };
        let size = wire.event.len() + wire.data.to_string().len();
        guard.push_back(wire.clone());
        session.backlog_bytes.fetch_add(size, Ordering::SeqCst);
        while session.backlog_bytes.load(Ordering::SeqCst) > SSE_BACKLOG_MAX_BYTES
            && guard.len() > 1
        {
            if let Some(old) = guard.pop_front() {
                let old_size = old.event.len() + old.data.to_string().len();
                let _ = session.backlog_bytes.fetch_update(
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                    |b| Some(b.saturating_sub(old_size.min(b))),
                );
            } else {
                break;
            }
        }
        wire
    };
    session.notify.notify_waiters();
    wire
}

#[derive(Debug, Deserialize)]
struct CodeEventsQuery {
    #[serde(alias = "after_seq")]
    after: Option<u64>,
}

async fn get_code_events(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CodeEventsQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let initial_after = query.after.unwrap_or_else(|| {
        headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    });

    let (tx, rx) = mpsc::unbounded_channel::<WireCodeEvent>();
    let session_clone = Arc::clone(&session);
    tokio::spawn(async move {
        let mut cursor = initial_after;
        loop {
            let notified = session_clone.notify.notified();
            let pending: Vec<WireCodeEvent> = {
                let guard = session_clone
                    .events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .filter(|ev| ev.seq > cursor)
                    .cloned()
                    .collect()
            };
            for ev in pending {
                cursor = ev.seq;
                if tx.send(ev).is_err() {
                    return;
                }
            }
            if tx.is_closed() {
                return;
            }
            notified.await;
        }
    });

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|wire| (Ok::<_, Infallible>(wire.to_sse()), rx))
    }));
    Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

async fn post_code_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let cancelled = match session.active_turn.lock() {
        Ok(guard) => {
            if let Some(ref sig) = *guard {
                sig.cancel();
                true
            } else {
                false
            }
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "active turn mutex poisoned",
            );
        }
    };

    Json(json!({
        "ok": true,
        "session_id": session_id,
        "cancelled": cancelled,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::{display_clean_path, read_git_branch};
    use std::path::Path;

    #[test]
    fn display_clean_path_strips_windows_verbatim_prefixes() {
        assert_eq!(
            display_clean_path(Path::new(r"\\?\C:\Users\demo\repo")),
            r"C:\Users\demo\repo"
        );
        assert_eq!(
            display_clean_path(Path::new(r"\\?\UNC\server\share\repo")),
            r"\\server\share\repo"
        );
        assert_eq!(
            display_clean_path(Path::new(r"C:\Users\demo\repo")),
            r"C:\Users\demo\repo"
        );
    }

    fn unique_git_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "maos_git_branch_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_git_branch_normal_branch() {
        let repo = unique_git_dir("normal");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/login\n").unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("feature/login"));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn read_git_branch_detached_head_returns_short_sha() {
        let repo = unique_git_dir("detached");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(
            repo.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("0123456"));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn read_git_branch_follows_worktree_gitdir_pointer() {
        let main = unique_git_dir("linked_main");
        let linked = main.join(".git/worktrees/w1");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(linked.join("HEAD"), "ref: refs/heads/hotfix\n").unwrap();
        let repo = unique_git_dir("worktree");
        let pointer = format!("gitdir: {}\n", linked.display());
        std::fs::write(repo.join(".git"), pointer).unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("hotfix"));
        let _ = std::fs::remove_dir_all(&main);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn read_git_branch_non_git_dir_returns_none() {
        let repo = unique_git_dir("plain");
        assert_eq!(read_git_branch(&repo), None);
        std::fs::write(repo.join(".git"), "not a gitdir pointer\n").unwrap();
        assert_eq!(read_git_branch(&repo), None);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
