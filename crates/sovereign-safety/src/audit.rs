//! Append-only JSONL SHA-256 hash-chained audit ledger (`AuditLog` / `AuditChain`).
//!
//! Guarantees:
//! - **Single writer:** one dedicated OS thread owns the append `File` handle and `audit.head`
//!   checkpoint; callers submit commands over an `std::sync::mpsc` channel and wait for the
//!   persisted `AuditEvent`.
//! - **Credential redaction:** all event payloads pass through [`crate::redaction::redact_value`]
//!   prior to SHA-256 hashing and disk persistence.
//! - **Monotonic `seq` across restarts:** reloads the existing chain and companion `audit.head`
//!   checkpoint on `open()` so subsequent appends continue monotonically (`seq == 0` starts with
//!   [`GENESIS_PREV_HASH`]).
//! - **Tamper + tail-truncation detection:** `verify()` checks canonical SHA-256 hashes, `seq`
//!   continuity, `prev_hash` links, line termination, and the companion `audit.head` checkpoint
//!   (`event_count`, `last_seq`, `last_hash`, `byte_len`).

use crate::evidence::canonical_json;
use crate::redaction::redact_value;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{AuditEvent, Result, SovereignError};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Canonical genesis `prev_hash` for `seq == 0` (64 lowercase hex zeros).
pub const GENESIS_PREV_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

const HEAD_SCHEMA_VERSION: u32 = 1;
const AUDIT_LOG_FILENAME: &str = "audit.jsonl";
const AUDIT_HEAD_FILENAME: &str = "audit.head";

/// Verification summary returned by [`AuditLog::verify`] and [`verify_audit_dir`],
/// matching `/api/audit/verify` in `docs/API.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditVerifyReport {
    pub ok: bool,
    pub checked_events: u64,
    pub error: Option<String>,
}

/// Companion head checkpoint stored atomically alongside `audit.jsonl` to detect
/// tail truncation and external file replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditHead {
    pub version: u32,
    pub event_count: u64,
    pub last_seq: Option<u64>,
    pub last_hash: String,
    pub byte_len: u64,
}

/// Compute the deterministic SHA-256 hash for an [`AuditEvent`] using canonical JSON.
pub fn hash_audit_event(seq: u64, ts: &str, event: &serde_json::Value, prev_hash: &str) -> String {
    let canonical_event = canonical_json(event);
    let payload = format!("{prev_hash}|{seq}|{ts}|{canonical_event}");
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    hex::encode(hasher.finalize())
}

enum WriterCmd {
    Append {
        event: serde_json::Value,
        reply: SyncSender<Result<AuditEvent>>,
    },
    Verify {
        reply: SyncSender<AuditVerifyReport>,
    },
    EventsSince {
        since_seq: u64,
        reply: SyncSender<Result<Vec<AuditEvent>>>,
    },
}

struct WriterState {
    audit_path: PathBuf,
    head_path: PathBuf,
    file: Option<File>,
    next_seq: u64,
    last_hash: String,
    byte_len: u64,
    corrupt_reason: Option<String>,
}

/// Thread-safe, `Clone + Send + Sync` handle to an append-only hash-chained audit ledger
/// backed by a single dedicated writer thread.
#[derive(Clone)]
pub struct AuditLog {
    inner: Arc<AuditLogInner>,
}

/// Alias matching design terminology (`AuditLog` / `AuditChain`).
pub type AuditChain = AuditLog;

struct AuditLogInner {
    audit_path: PathBuf,
    head_path: PathBuf,
    tx: Mutex<Option<Sender<WriterCmd>>>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for AuditLogInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            let _ = guard.take();
        }
        if let Ok(mut guard) = self.handle.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditLog")
            .field("audit_path", &self.inner.audit_path)
            .field("head_path", &self.inner.head_path)
            .finish()
    }
}

impl AuditLog {
    /// Open (or initialize) an audit ledger in `dir`, using `dir/audit.jsonl` and `dir/audit.head`.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        Self::open_paths(dir.join(AUDIT_LOG_FILENAME), dir.join(AUDIT_HEAD_FILENAME))
    }

    /// Open (or initialize) an audit ledger at an explicit JSONL path and companion `.head` path.
    pub fn open_file(audit_path: impl AsRef<Path>) -> Result<Self> {
        let audit_path = audit_path.as_ref().to_path_buf();
        let head_path = companion_head_path(&audit_path);
        Self::open_paths(audit_path, head_path)
    }

    fn open_paths(audit_path: PathBuf, head_path: PathBuf) -> Result<Self> {
        if audit_path.as_os_str().is_empty() {
            return Err(SovereignError::InvalidInput(
                "audit log path cannot be empty".to_string(),
            ));
        }
        if let Ok(meta) = std::fs::metadata(&audit_path) {
            if !meta.is_file() {
                return Err(SovereignError::InvalidInput(format!(
                    "audit log path '{}' is not a regular file",
                    audit_path.display()
                )));
            }
        }
        if let Ok(meta) = std::fs::metadata(&head_path) {
            if !meta.is_file() {
                return Err(SovereignError::InvalidInput(format!(
                    "audit head path '{}' is not a regular file",
                    head_path.display()
                )));
            }
        }

        if let Some(parent) = audit_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to create audit directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }

        let initial_verify = verify_audit_files(&audit_path, &head_path);
        let (next_seq, last_hash, byte_len, corrupt_reason) = if initial_verify.ok {
            if initial_verify.checked_events == 0 {
                (0, GENESIS_PREV_HASH.to_string(), 0, None)
            } else {
                let head = read_head_file(&head_path).map_err(SovereignError::Io)?;
                (head.event_count, head.last_hash, head.byte_len, None)
            }
        } else {
            (
                initial_verify.checked_events,
                GENESIS_PREV_HASH.to_string(),
                0,
                Some(
                    initial_verify
                        .error
                        .unwrap_or_else(|| "audit ledger failed startup verification".to_string()),
                ),
            )
        };

        let (tx, rx) = mpsc::channel();
        let state = WriterState {
            audit_path: audit_path.clone(),
            head_path: head_path.clone(),
            file: None,
            next_seq,
            last_hash,
            byte_len,
            corrupt_reason,
        };

        let handle = std::thread::Builder::new()
            .name("sovereign-audit-writer".to_string())
            .spawn(move || writer_loop(state, rx))
            .map_err(|e| {
                SovereignError::Internal(format!("failed to spawn audit writer thread: {e}"))
            })?;

        Ok(Self {
            inner: Arc::new(AuditLogInner {
                audit_path,
                head_path,
                tx: Mutex::new(Some(tx)),
                handle: Mutex::new(Some(handle)),
            }),
        })
    }

    /// Path to `audit.jsonl`.
    pub fn audit_path(&self) -> &Path {
        &self.inner.audit_path
    }

    /// Path to companion `audit.head`.
    pub fn head_path(&self) -> &Path {
        &self.inner.head_path
    }

    fn send_cmd<T>(&self, build: impl FnOnce(SyncSender<T>) -> WriterCmd) -> Result<T> {
        let tx = {
            let guard = self.inner.tx.lock().map_err(|_| {
                SovereignError::Internal("audit writer channel mutex poisoned".to_string())
            })?;
            guard.as_ref().cloned().ok_or_else(|| {
                SovereignError::Unavailable("audit writer thread is closed".to_string())
            })?
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(build(reply_tx)).map_err(|_| {
            SovereignError::Unavailable("audit writer thread stopped unexpectedly".to_string())
        })?;
        reply_rx.recv().map_err(|_| {
            SovereignError::Unavailable("audit writer dropped reply before responding".to_string())
        })
    }

    /// Redact credentials from `event`, compute its SHA-256 chain link, append it to
    /// `audit.jsonl`, atomically update `audit.head`, and return the persisted [`AuditEvent`].
    pub fn append(&self, event: serde_json::Value) -> Result<AuditEvent> {
        self.send_cmd(|reply| WriterCmd::Append { event, reply })?
    }

    /// Verify the full on-disk hash chain and companion `audit.head` checkpoint through the
    /// writer thread (ensuring linearizability with concurrent appends).
    pub fn verify(&self) -> Result<AuditVerifyReport> {
        self.send_cmd(|reply| WriterCmd::Verify { reply })
    }

    /// Return all recorded [`AuditEvent`] entries with `seq >= since_seq`.
    pub fn events_since(&self, since_seq: u64) -> Result<Vec<AuditEvent>> {
        self.send_cmd(|reply| WriterCmd::EventsSince { since_seq, reply })?
    }
}

fn companion_head_path(audit_path: &Path) -> PathBuf {
    if audit_path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
        audit_path.with_extension("head")
    } else {
        let mut os = audit_path.as_os_str().to_os_string();
        os.push(".head");
        PathBuf::from(os)
    }
}

fn writer_loop(mut state: WriterState, rx: Receiver<WriterCmd>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCmd::Append { event, reply } => {
                let res = handle_append(&mut state, event);
                let _ = reply.send(res);
            }
            WriterCmd::Verify { reply } => {
                let report = verify_audit_files(&state.audit_path, &state.head_path);
                let _ = reply.send(report);
            }
            WriterCmd::EventsSince { since_seq, reply } => {
                let res = read_events_since_file(&state.audit_path, since_seq);
                let _ = reply.send(res);
            }
        }
    }
    if let Some(mut f) = state.file.take() {
        let _ = f.flush();
    }
}

fn handle_append(state: &mut WriterState, event: serde_json::Value) -> Result<AuditEvent> {
    if let Some(ref reason) = state.corrupt_reason {
        return Err(SovereignError::PolicyDenied(format!(
            "refusing append to compromised audit ledger: {reason}"
        )));
    }

    // Fail closed if the on-disk file was externally modified or truncated while open.
    match std::fs::metadata(&state.audit_path) {
        Ok(meta) => {
            if meta.len() != state.byte_len {
                let msg = format!(
                    "audit log length changed externally on disk (expected {} bytes, found {} bytes)",
                    state.byte_len,
                    meta.len()
                );
                state.corrupt_reason = Some(msg.clone());
                return Err(SovereignError::PolicyDenied(msg));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if state.byte_len != 0 || state.next_seq != 0 {
                let msg = "audit log disappeared externally on disk".to_string();
                state.corrupt_reason = Some(msg.clone());
                return Err(SovereignError::PolicyDenied(msg));
            }
        }
        Err(e) => {
            return Err(SovereignError::Io(format!(
                "failed to stat audit log '{}': {e}",
                state.audit_path.display()
            )));
        }
    }

    if state.next_seq > 0 {
        match read_head_file(&state.head_path) {
            Ok(head) => {
                if head.event_count != state.next_seq
                    || head.last_seq != Some(state.next_seq - 1)
                    || head.last_hash != state.last_hash
                    || head.byte_len != state.byte_len
                {
                    let msg = format!(
                        "audit head checkpoint '{}' changed externally while ledger was open",
                        state.head_path.display()
                    );
                    state.corrupt_reason = Some(msg.clone());
                    return Err(SovereignError::PolicyDenied(msg));
                }
            }
            Err(reason) => {
                let msg = format!(
                    "audit head checkpoint '{}' compromised while ledger was open: {reason}",
                    state.head_path.display()
                );
                state.corrupt_reason = Some(msg.clone());
                return Err(SovereignError::PolicyDenied(msg));
            }
        }
    }

    let redacted = redact_value(&event).sanitized;
    let seq = state.next_seq;
    let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let prev_hash = state.last_hash.clone();
    let hash = hash_audit_event(seq, &ts, &redacted, &prev_hash);

    let record = AuditEvent {
        seq,
        ts,
        event: redacted,
        prev_hash,
        hash,
    };

    let mut line = serde_json::to_string(&record)
        .map_err(|e| SovereignError::Internal(format!("failed to serialize audit event: {e}")))?;
    line.push('\n');
    let line_bytes = line.as_bytes();

    if state.file.is_none() {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&state.audit_path)
            .map_err(|e| {
                SovereignError::Io(format!(
                    "failed to open audit log '{}' for append: {e}",
                    state.audit_path.display()
                ))
            })?;
        state.file = Some(file);
    }

    {
        let file = state
            .file
            .as_mut()
            .ok_or_else(|| SovereignError::Internal("audit file handle missing".to_string()))?;
        file.write_all(line_bytes).map_err(|e| {
            state.corrupt_reason = Some(format!("write failed: {e}"));
            SovereignError::Io(format!(
                "failed to append to audit log '{}': {e}",
                state.audit_path.display()
            ))
        })?;
        file.flush().map_err(|e| {
            state.corrupt_reason = Some(format!("flush failed: {e}"));
            SovereignError::Io(format!("failed to flush audit log: {e}"))
        })?;
        file.sync_data().map_err(|e| {
            state.corrupt_reason = Some(format!("sync failed: {e}"));
            SovereignError::Io(format!("failed to sync audit log: {e}"))
        })?;
    }

    let new_byte_len = state.byte_len + line_bytes.len() as u64;
    let head = AuditHead {
        version: HEAD_SCHEMA_VERSION,
        event_count: seq + 1,
        last_seq: Some(seq),
        last_hash: record.hash.clone(),
        byte_len: new_byte_len,
    };

    write_head_atomic(&state.head_path, &head).map_err(|e| {
        state.corrupt_reason = Some(format!("head checkpoint write failed: {e}"));
        SovereignError::Io(e)
    })?;

    state.next_seq = seq + 1;
    state.last_hash = record.hash.clone();
    state.byte_len = new_byte_len;

    Ok(record)
}

fn write_head_atomic(head_path: &Path, head: &AuditHead) -> std::result::Result<(), String> {
    let mut tmp_os = head_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    let payload = serde_json::to_vec_pretty(head)
        .map_err(|e| format!("failed to serialize audit head: {e}"))?;
    {
        let mut tmp = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| format!("failed to open temp head '{}': {e}", tmp_path.display()))?;
        tmp.write_all(&payload)
            .map_err(|e| format!("failed to write temp head '{}': {e}", tmp_path.display()))?;
        tmp.flush()
            .map_err(|e| format!("failed to flush temp head '{}': {e}", tmp_path.display()))?;
        tmp.sync_data()
            .map_err(|e| format!("failed to sync temp head '{}': {e}", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, head_path).map_err(|e| {
        format!(
            "failed to rename '{}' -> '{}': {e}",
            tmp_path.display(),
            head_path.display()
        )
    })?;
    Ok(())
}

fn read_head_file(head_path: &Path) -> std::result::Result<AuditHead, String> {
    let bytes = std::fs::read(head_path)
        .map_err(|e| format!("failed to read audit head '{}': {e}", head_path.display()))?;
    let head: AuditHead = serde_json::from_slice(&bytes)
        .map_err(|e| format!("corrupt audit head JSON '{}': {e}", head_path.display()))?;
    if head.version != HEAD_SCHEMA_VERSION {
        return Err(format!(
            "unsupported audit head schema version {} (expected {HEAD_SCHEMA_VERSION})",
            head.version
        ));
    }
    if head.event_count == 0 {
        if head.last_seq.is_some() || head.last_hash != GENESIS_PREV_HASH || head.byte_len != 0 {
            return Err("inconsistent empty audit head checkpoint".to_string());
        }
    } else if head.last_seq != Some(head.event_count - 1)
        || head.last_hash.len() != 64
        || !head
            .last_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err("inconsistent non-empty audit head checkpoint".to_string());
    }
    Ok(head)
}

fn read_events_since_file(audit_path: &Path, since_seq: u64) -> Result<Vec<AuditEvent>> {
    let file = match File::open(audit_path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(SovereignError::Io(format!(
                "failed to open audit log '{}': {e}",
                audit_path.display()
            )));
        }
    };

    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut events = Vec::new();
    let mut line_no = 0u64;

    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).map_err(|e| {
            SovereignError::Io(format!(
                "failed reading audit log '{}': {e}",
                audit_path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        line_no += 1;
        let trimmed = if buf.ends_with(b"\n") {
            &buf[..buf.len() - 1]
        } else {
            &buf[..]
        };
        if trimmed.is_empty() {
            return Err(SovereignError::Internal(format!(
                "empty line in audit log at line {line_no}"
            )));
        }
        let ev: AuditEvent = serde_json::from_slice(trimmed).map_err(|e| {
            SovereignError::Internal(format!("corrupt audit JSON at line {line_no}: {e}"))
        })?;
        if ev.seq >= since_seq {
            events.push(ev);
        }
    }

    Ok(events)
}

/// Verify an audit ledger directory (`dir/audit.jsonl` + `dir/audit.head`) without opening a writer thread.
pub fn verify_audit_dir(dir: impl AsRef<Path>) -> AuditVerifyReport {
    let dir = dir.as_ref();
    verify_audit_files(
        &dir.join(AUDIT_LOG_FILENAME),
        &dir.join(AUDIT_HEAD_FILENAME),
    )
}

/// Verify explicit `audit.jsonl` and `audit.head` paths without mutating any files.
pub fn verify_audit_files(audit_path: &Path, head_path: &Path) -> AuditVerifyReport {
    let fail = |checked_events: u64, msg: String| AuditVerifyReport {
        ok: false,
        checked_events,
        error: Some(msg),
    };

    let audit_meta = match std::fs::metadata(audit_path) {
        Ok(m) => {
            if !m.is_file() {
                return fail(
                    0,
                    format!(
                        "audit path '{}' is not a regular file",
                        audit_path.display()
                    ),
                );
            }
            Some(m)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return fail(
                0,
                format!("failed to stat audit log '{}': {e}", audit_path.display()),
            );
        }
    };

    let head_opt = match std::fs::metadata(head_path) {
        Ok(m) => {
            if !m.is_file() {
                return fail(
                    0,
                    format!(
                        "audit head path '{}' is not a regular file",
                        head_path.display()
                    ),
                );
            }
            match read_head_file(head_path) {
                Ok(h) => Some(h),
                Err(e) => return fail(0, e),
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return fail(
                0,
                format!("failed to stat audit head '{}': {e}", head_path.display()),
            );
        }
    };

    let Some(meta) = audit_meta else {
        return match head_opt {
            None => AuditVerifyReport {
                ok: true,
                checked_events: 0,
                error: None,
            },
            Some(head) if head.event_count == 0 && head.byte_len == 0 => AuditVerifyReport {
                ok: true,
                checked_events: 0,
                error: None,
            },
            Some(head) => fail(
                0,
                format!(
                    "audit log '{}' is missing while head checkpoint expects {} events ({} bytes)",
                    audit_path.display(),
                    head.event_count,
                    head.byte_len
                ),
            ),
        };
    };

    let disk_len = meta.len();
    if disk_len == 0 {
        return match head_opt {
            None => AuditVerifyReport {
                ok: true,
                checked_events: 0,
                error: None,
            },
            Some(head) if head.event_count == 0 && head.byte_len == 0 => AuditVerifyReport {
                ok: true,
                checked_events: 0,
                error: None,
            },
            Some(head) => fail(
                0,
                format!(
                    "audit log '{}' is empty (0 bytes) while head checkpoint expects {} events ({} bytes)",
                    audit_path.display(),
                    head.event_count,
                    head.byte_len
                ),
            ),
        };
    }

    let Some(head) = head_opt else {
        return fail(
            0,
            format!(
                "missing companion head checkpoint '{}' for non-empty audit log '{}'",
                head_path.display(),
                audit_path.display()
            ),
        );
    };

    let file = match File::open(audit_path) {
        Ok(f) => f,
        Err(e) => {
            return fail(
                0,
                format!("failed to open audit log '{}': {e}", audit_path.display()),
            );
        }
    };

    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut checked_events: u64 = 0;
    let mut expected_prev_hash = GENESIS_PREV_HASH.to_string();
    let mut total_bytes: u64 = 0;

    loop {
        buf.clear();
        let n = match reader.read_until(b'\n', &mut buf) {
            Ok(n) => n,
            Err(e) => {
                return fail(
                    checked_events,
                    format!("I/O error reading line {}: {e}", checked_events + 1),
                );
            }
        };
        if n == 0 {
            break;
        }
        total_bytes += n as u64;

        if !buf.ends_with(b"\n") {
            return fail(
                checked_events,
                format!(
                    "tail truncation detected: line {} is missing terminating newline",
                    checked_events + 1
                ),
            );
        }

        let line_bytes = &buf[..buf.len() - 1];
        if line_bytes.is_empty() {
            return fail(
                checked_events,
                format!("corrupt empty line at line {}", checked_events + 1),
            );
        }
        if line_bytes.ends_with(b"\r") {
            return fail(
                checked_events,
                format!(
                    "unexpected CRLF line ending at line {} (expected canonical LF)",
                    checked_events + 1
                ),
            );
        }

        let ev: AuditEvent = match serde_json::from_slice(line_bytes) {
            Ok(ev) => ev,
            Err(e) => {
                return fail(
                    checked_events,
                    format!("corrupt JSON at line {}: {e}", checked_events + 1),
                );
            }
        };

        if ev.seq != checked_events {
            return fail(
                checked_events,
                format!(
                    "sequence mismatch at line {}: found seq {}, expected {} (possible deletion or reordering)",
                    checked_events + 1,
                    ev.seq,
                    checked_events
                ),
            );
        }

        if ev.prev_hash != expected_prev_hash {
            return fail(
                checked_events,
                format!(
                    "prev_hash mismatch at seq {}: expected '{}', found '{}'",
                    ev.seq, expected_prev_hash, ev.prev_hash
                ),
            );
        }

        let computed_hash = hash_audit_event(ev.seq, &ev.ts, &ev.event, &ev.prev_hash);
        if ev.hash != computed_hash {
            return fail(
                checked_events,
                format!(
                    "hash mismatch at seq {}: stored '{}', computed '{}'",
                    ev.seq, ev.hash, computed_hash
                ),
            );
        }

        expected_prev_hash = ev.hash;
        checked_events += 1;
    }

    if checked_events != head.event_count {
        return fail(
            checked_events,
            format!(
                "tail truncation or head count mismatch: audit log has {} events, head checkpoint expects {}",
                checked_events, head.event_count
            ),
        );
    }

    if total_bytes != head.byte_len || disk_len != head.byte_len {
        return fail(
            checked_events,
            format!(
                "tail truncation or byte length mismatch: audit log has {} bytes, head checkpoint expects {} bytes",
                total_bytes, head.byte_len
            ),
        );
    }

    if expected_prev_hash != head.last_hash {
        return fail(
            checked_events,
            format!(
                "head last_hash mismatch: log tail hash '{}', head checkpoint '{}'",
                expected_prev_hash, head.last_hash
            ),
        );
    }

    if checked_events.checked_sub(1) != head.last_seq {
        return fail(
            checked_events,
            format!(
                "head last_seq mismatch: log last seq {:?}, head checkpoint {:?}",
                checked_events.checked_sub(1),
                head.last_seq
            ),
        );
    }

    AuditVerifyReport {
        ok: true,
        checked_events,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_audit_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sovereign-safety-audit-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn clean_empty_and_populated_verification() {
        let dir = temp_audit_dir("clean");
        {
            let log = AuditLog::open(&dir).unwrap();
            let empty_report = log.verify().unwrap();
            assert!(empty_report.ok);
            assert_eq!(empty_report.checked_events, 0);
            assert!(empty_report.error.is_none());

            let e0 = log
                .append(serde_json::json!({"kind": "daemon_started", "mode": "loopback"}))
                .unwrap();
            assert_eq!(e0.seq, 0);
            assert_eq!(e0.prev_hash, GENESIS_PREV_HASH);

            let e1 = log
                .append(serde_json::json!({"kind": "kb_ingest", "docs": 4}))
                .unwrap();
            assert_eq!(e1.seq, 1);
            assert_eq!(e1.prev_hash, e0.hash);

            let report = log.verify().unwrap();
            assert!(report.ok);
            assert_eq!(report.checked_events, 2);
            assert!(report.error.is_none());

            let all = log.events_since(0).unwrap();
            assert_eq!(all.len(), 2);
            let since_1 = log.events_since(1).unwrap();
            assert_eq!(since_1.len(), 1);
            assert_eq!(since_1[0].seq, 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redacts_secrets_before_hashing_and_disk_persistence() {
        let dir = temp_audit_dir("redact");
        let secret_api_key = "sk-proj-SECRETKEY998877665544332211";
        let secret_password = "SUPER_SECRET_DB_PASSWORD_XYZ";
        let secret_bearer = "Bearer SECRET_TOKEN_ABCDEF1234567890";

        {
            let log = AuditLog::open(&dir).unwrap();
            let ev = log
                .append(serde_json::json!({
                    "kind": "tool_call",
                    "apiKey": secret_api_key,
                    "password": secret_password,
                    "authHeader": secret_bearer,
                    "note": format!("password={secret_password}"),
                    "tool": "kb_search"
                }))
                .unwrap();

            assert_eq!(ev.event["apiKey"], "[REDACTED]");
            assert_eq!(ev.event["password"], "[REDACTED]");
            assert_eq!(ev.event["authHeader"], "Bearer [REDACTED]");
            assert_eq!(ev.event["note"], "password=[REDACTED]");
            assert_eq!(ev.event["tool"], "kb_search");

            let raw = std::fs::read_to_string(log.audit_path()).unwrap();
            assert!(!raw.contains(secret_api_key));
            assert!(!raw.contains(secret_password));
            assert!(!raw.contains("SECRET_TOKEN_ABCDEF1234567890"));
            assert!(raw.contains("[REDACTED]"));

            let report = log.verify().unwrap();
            assert!(report.ok);
            assert_eq!(report.checked_events, 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reloads_across_restarts_with_monotonic_seq() {
        let dir = temp_audit_dir("restart");
        let last_hash_run1;
        {
            let log = AuditLog::open(&dir).unwrap();
            let e0 = log.append(serde_json::json!({"step": 0})).unwrap();
            let e1 = log.append(serde_json::json!({"step": 1})).unwrap();
            assert_eq!(e0.seq, 0);
            assert_eq!(e1.seq, 1);
            last_hash_run1 = e1.hash.clone();
        }

        // Reopen on the same directory
        {
            let log2 = AuditLog::open(&dir).unwrap();
            let e2 = log2.append(serde_json::json!({"step": 2})).unwrap();
            assert_eq!(e2.seq, 2);
            assert_eq!(e2.prev_hash, last_hash_run1);

            let e3 = log2.append(serde_json::json!({"step": 3})).unwrap();
            assert_eq!(e3.seq, 3);
            assert_eq!(e3.prev_hash, e2.hash);

            let report = log2.verify().unwrap();
            assert!(report.ok);
            assert_eq!(report.checked_events, 4);
        }

        // Verify standalone without opening a writer
        let standalone = verify_audit_dir(&dir);
        assert!(standalone.ok);
        assert_eq!(standalone.checked_events, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_mid_file_tampering_deletion_and_json_corruption() {
        let dir = temp_audit_dir("tamper");
        {
            let log = AuditLog::open(&dir).unwrap();
            log.append(serde_json::json!({"step": 0})).unwrap();
            log.append(serde_json::json!({"step": 1})).unwrap();
            log.append(serde_json::json!({"step": 2})).unwrap();
        }

        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let original = std::fs::read_to_string(&audit_path).unwrap();
        let lines: Vec<&str> = original.lines().collect();
        assert_eq!(lines.len(), 3);

        // 1. Mid-file payload modification
        {
            let mut tampered: AuditEvent = serde_json::from_str(lines[1]).unwrap();
            tampered.event = serde_json::json!({"step": 999});
            let modified = format!(
                "{}\n{}\n{}\n",
                lines[0],
                serde_json::to_string(&tampered).unwrap(),
                lines[2]
            );
            std::fs::write(&audit_path, modified).unwrap();

            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
            assert!(rep.error.as_deref().unwrap_or("").contains("hash mismatch"));
        }

        // 2. Mid-file line deletion
        {
            let deleted = format!("{}\n{}\n", lines[0], lines[2]);
            std::fs::write(&audit_path, deleted).unwrap();
            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
        }

        // 3. Corrupt JSON mid-file
        {
            let corrupt = format!("{}\n{{broken json\n{}\n", lines[0], lines[2]);
            std::fs::write(&audit_path, corrupt).unwrap();
            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
            assert!(rep.error.as_deref().unwrap_or("").contains("corrupt JSON"));
        }

        // Reopening compromised ledger fails closed on append while still reporting verify error
        {
            let log = AuditLog::open(&dir).unwrap();
            assert!(!log.verify().unwrap().ok);
            let err = log.append(serde_json::json!({"step": 3})).unwrap_err();
            assert!(matches!(err, SovereignError::PolicyDenied(_)));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_tail_truncation_whole_lines_partial_line_and_full_wipe() {
        let dir = temp_audit_dir("tail-trunc");
        {
            let log = AuditLog::open(&dir).unwrap();
            log.append(serde_json::json!({"step": 0})).unwrap();
            log.append(serde_json::json!({"step": 1})).unwrap();
            log.append(serde_json::json!({"step": 2})).unwrap();
        }

        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let original = std::fs::read(&audit_path).unwrap();
        let original_text = String::from_utf8(original.clone()).unwrap();
        let lines: Vec<&str> = original_text.lines().collect();

        // 1. Tail truncation removing the final complete event (lines 0 and 1 remain valid prefix!)
        {
            let truncated = format!("{}\n{}\n", lines[0], lines[1]);
            std::fs::write(&audit_path, truncated).unwrap();
            let log = AuditLog::open(&dir).unwrap();
            let rep = log.verify().unwrap();
            assert!(!rep.ok);
            assert_eq!(rep.checked_events, 2);
            assert!(rep
                .error
                .as_deref()
                .unwrap_or("")
                .contains("tail truncation"));
        }

        // 2. Partial-line tail truncation (chopping final bytes)
        {
            let partial = &original[..original.len() - 5];
            std::fs::write(&audit_path, partial).unwrap();
            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
        }

        // 3. Full truncation to 0 bytes
        {
            std::fs::write(&audit_path, b"").unwrap();
            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
            assert!(rep.error.as_deref().unwrap_or("").contains("empty"));
        }

        // 4. Deleting audit.head while audit.jsonl is non-empty
        {
            std::fs::write(&audit_path, &original).unwrap();
            std::fs::remove_file(dir.join(AUDIT_HEAD_FILENAME)).unwrap();
            let rep = verify_audit_dir(&dir);
            assert!(!rep.ok);
            assert!(rep.error.as_deref().unwrap_or("").contains("head"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_appends_through_single_writer_keep_strict_monotonic_seq() {
        let dir = temp_audit_dir("concurrent");
        {
            let log = AuditLog::open(&dir).unwrap();
            let mut handles = Vec::new();
            for t in 0..4u64 {
                let log_clone = log.clone();
                handles.push(std::thread::spawn(move || {
                    for i in 0..10u64 {
                        log_clone
                            .append(serde_json::json!({"thread": t, "iter": i}))
                            .unwrap();
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }

            let rep = log.verify().unwrap();
            assert!(rep.ok);
            assert_eq!(rep.checked_events, 40);

            let events = log.events_since(0).unwrap();
            assert_eq!(events.len(), 40);
            for (idx, ev) in events.iter().enumerate() {
                assert_eq!(ev.seq, idx as u64);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn supports_paths_with_spaces_custom_file_and_detects_tampered_head() {
        let base = temp_audit_dir("space dir test");
        let custom_jsonl = base.join("custom audit.jsonl");
        {
            let log = AuditLog::open_file(&custom_jsonl).unwrap();
            assert_eq!(log.head_path(), base.join("custom audit.head"));
            let e0 = log.append(serde_json::json!({"ok": true})).unwrap();
            let e1 = log.append(serde_json::json!({"ok": true})).unwrap();
            assert_eq!(e0.seq, 0);
            assert_eq!(e1.seq, 1);
            assert!(log.verify().unwrap().ok);
        }

        // Tamper audit.head count/last_hash to mismatch audit.jsonl
        let head_path = base.join("custom audit.head");
        let mut head = read_head_file(&head_path).unwrap();
        head.last_hash = "f".repeat(64);
        std::fs::write(&head_path, serde_json::to_vec_pretty(&head).unwrap()).unwrap();

        let rep = verify_audit_files(&custom_jsonl, &head_path);
        assert!(!rep.ok);
        assert!(rep.error.as_deref().unwrap_or("").contains("last_hash"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_invalid_paths_and_fails_closed_if_head_deleted_while_open() {
        let empty_err = AuditLog::open_file("").unwrap_err();
        assert!(matches!(empty_err, SovereignError::InvalidInput(_)));

        let dir = temp_audit_dir("live-head");
        let dir_err = AuditLog::open_file(&dir).unwrap_err();
        assert!(matches!(dir_err, SovereignError::InvalidInput(_)));

        {
            let log = AuditLog::open(&dir).unwrap();
            log.append(serde_json::json!({"float": 1.5, "nested": {"z": 2, "a": 1}}))
                .unwrap();
            assert!(log.verify().unwrap().ok);

            // External process deletes audit.head while writer thread is running
            std::fs::remove_file(log.head_path()).unwrap();
            let append_err = log.append(serde_json::json!({"step": 1})).unwrap_err();
            assert!(matches!(append_err, SovereignError::PolicyDenied(_)));
            assert!(!log.verify().unwrap().ok);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
