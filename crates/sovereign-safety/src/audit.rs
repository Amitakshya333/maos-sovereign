//! Append-only JSONL HMAC-SHA256 hash-chained audit ledger (`AuditLog` / `AuditChain`).
//!
//! Guarantees:
//! - **Single writer:** one dedicated OS thread owns the append `File` handle and `audit.head`
//!   checkpoint; callers submit commands over an `std::sync::mpsc` channel and wait for the
//!   persisted `AuditEvent`.
//! - **Keyed HMAC-SHA256 chain:** each entry is authenticated with an HMAC-SHA256 key stored
//!   outside `data_dir` (DPAPI-sealed on Windows, `0600` file on Unix), preventing an attacker
//!   with write access to `audit.jsonl`/`audit.head` from forging a valid chain.
//! - **Credential redaction:** all event payloads pass through [`crate::redaction::redact_value`]
//!   prior to HMAC computation and disk persistence.
//! - **Monotonic `seq` across restarts:** reloads the existing chain and companion `audit.head`
//!   checkpoint on `open()` so subsequent appends continue monotonically (`seq == 0` starts with
//!   [`GENESIS_PREV_HASH`]).
//! - **Tamper + tail-truncation + key-loss detection:** `verify()` reports
//!   [`AuditVerifyStatus::KeyMissing`] distinctly from [`AuditVerifyStatus::Tampered`], while
//!   `verify_incremental()` keeps `/api/status` O(1) when steady-state and O(delta) on new tail
//!   writes.

use crate::evidence::canonical_json;
use crate::key_protect::{
    create_and_store_key, default_key_path_for_audit_dir, ensure_key_outside_dir,
    load_existing_key, KeyLoadResult,
};
use crate::redaction::redact_value;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{AuditEvent, Result, SovereignError};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::UNIX_EPOCH;

/// Canonical genesis `prev_hash` for `seq == 0` (64 lowercase hex zeros).
pub const GENESIS_PREV_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

const HEAD_SCHEMA_VERSION: u32 = 2;
const ANCHOR_SCHEMA_VERSION: u32 = 1;
const AUDIT_LOG_FILENAME: &str = "audit.jsonl";
const AUDIT_HEAD_FILENAME: &str = "audit.head";

/// Distinct outcome category for audit verification (`key_missing` vs `tampered`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditVerifyStatus {
    #[default]
    Verified,
    KeyMissing,
    Tampered,
    IoError,
}

/// Verification summary returned by [`AuditLog::verify`] and [`verify_audit_dir`],
/// matching `/api/audit/verify` in `docs/API.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditVerifyReport {
    pub ok: bool,
    #[serde(default)]
    pub status: AuditVerifyStatus,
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
    pub head_mac: String,
}

/// High-water checkpoint stored outside `data_dir` next to the HMAC key file so consistent
/// ledger truncation + rewritten `audit.head` or deleting log/head while keeping the key
/// cannot reset verification back to `Verified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditAnchor {
    pub version: u32,
    pub event_count: u64,
    pub last_seq: Option<u64>,
    pub last_hash: String,
    pub anchor_mac: String,
}

/// Compute the external high-water anchor path paired with `key_path`.
pub fn anchor_path_for_key(key_path: &Path) -> PathBuf {
    let mut os = key_path.as_os_str().to_os_string();
    os.push(".anchor");
    PathBuf::from(os)
}

/// Compute keyed HMAC-SHA256 over [`AuditHead`] fields.
pub fn compute_head_mac(
    key: &[u8; 32],
    event_count: u64,
    last_seq: Option<u64>,
    last_hash: &str,
    byte_len: u64,
) -> String {
    let seq_str = last_seq
        .map(|s| s.to_string())
        .unwrap_or_else(|| "none".to_owned());
    let payload =
        format!("head|{HEAD_SCHEMA_VERSION}|{event_count}|{seq_str}|{last_hash}|{byte_len}");
    hex::encode(hmac_sha256(key, payload.as_bytes()))
}

fn compute_anchor_mac(
    key: &[u8; 32],
    event_count: u64,
    last_seq: Option<u64>,
    last_hash: &str,
) -> String {
    let seq_str = last_seq
        .map(|s| s.to_string())
        .unwrap_or_else(|| "none".to_owned());
    let payload = format!("anchor|{ANCHOR_SCHEMA_VERSION}|{event_count}|{seq_str}|{last_hash}");
    hex::encode(hmac_sha256(key, payload.as_bytes()))
}

/// Compute RFC 2104 HMAC-SHA256 over `message` using `key`.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut k_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let mut h = Sha256::new();
        h.update(key);
        let digest = h.finalize();
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut tag = [0u8; 32];
    tag.copy_from_slice(&out);
    tag
}

/// Compute the deterministic HMAC-SHA256 tag for an [`AuditEvent`] using canonical JSON.
pub fn hash_audit_event_keyed(
    key: &[u8; 32],
    seq: u64,
    ts: &str,
    event: &serde_json::Value,
    prev_hash: &str,
) -> String {
    let canonical_event = canonical_json(event);
    let payload = format!("{prev_hash}|{seq}|{ts}|{canonical_event}");
    hex::encode(hmac_sha256(key, payload.as_bytes()))
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

enum WriterCmd {
    AppendBatch {
        events: Vec<serde_json::Value>,
        reply: SyncSender<Result<Vec<AuditEvent>>>,
    },
    Verify {
        reply: SyncSender<AuditVerifyReport>,
    },
    VerifyIncremental {
        reply: SyncSender<AuditVerifyReport>,
    },
    EventsSince {
        since_seq: u64,
        reply: SyncSender<Result<Vec<AuditEvent>>>,
    },
    EventsTail {
        since_seq: u64,
        limit: usize,
        reply: SyncSender<Result<Vec<AuditEvent>>>,
    },
}

struct WriterState {
    audit_path: PathBuf,
    head_path: PathBuf,
    key_path: PathBuf,
    hmac_key: Option<[u8; 32]>,
    file: Option<File>,
    next_seq: u64,
    last_hash: String,
    byte_len: u64,
    last_mtime_nanos: Option<u128>,
    corrupt_reason: Option<String>,
    corrupt_status: Option<AuditVerifyStatus>,
}

/// Thread-safe, `Clone + Send + Sync` handle to an append-only HMAC-chained audit ledger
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
    key_path: PathBuf,
    _lock_file: File,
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
            .field("key_path", &self.inner.key_path)
            .finish()
    }
}

impl AuditLog {
    /// Open (or initialize) an audit ledger in `dir`, using `dir/audit.jsonl`, `dir/audit.head`,
    /// and an OS-protected HMAC key stored outside `dir`.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir).map_err(|e| {
            SovereignError::Io(format!(
                "failed to create audit directory '{}': {e}",
                dir.display()
            ))
        })?;
        let key_path = default_key_path_for_audit_dir(dir);
        Self::open_paths_with_key(
            dir.join(AUDIT_LOG_FILENAME),
            dir.join(AUDIT_HEAD_FILENAME),
            key_path,
        )
    }

    /// Open (or initialize) an audit ledger at an explicit JSONL path and companion `.head` path,
    /// storing the HMAC key outside the audit directory.
    pub fn open_file(audit_path: impl AsRef<Path>) -> Result<Self> {
        let audit_path = audit_path.as_ref().to_path_buf();
        validate_audit_file_path(&audit_path)?;
        let parent_dir = audit_parent_dir(&audit_path);
        if !parent_dir.as_os_str().is_empty() && parent_dir != Path::new(".") {
            std::fs::create_dir_all(&parent_dir).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to create audit directory '{}': {e}",
                    parent_dir.display()
                ))
            })?;
        }
        let head_path = companion_head_path(&audit_path);
        let key_path = default_key_path_for_audit_dir(&parent_dir);
        Self::open_paths_with_key(audit_path, head_path, key_path)
    }

    /// Open (or initialize) an audit ledger using an explicit external HMAC key path.
    pub fn open_with_key_file(
        audit_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> Result<Self> {
        let audit_path = audit_path.as_ref().to_path_buf();
        validate_audit_file_path(&audit_path)?;
        let head_path = companion_head_path(&audit_path);
        Self::open_paths_with_key(audit_path, head_path, key_path.as_ref().to_path_buf())
    }

    fn open_paths_with_key(
        audit_path: PathBuf,
        head_path: PathBuf,
        key_path: PathBuf,
    ) -> Result<Self> {
        validate_audit_file_path(&audit_path)?;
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

        let parent_dir = audit_parent_dir(&audit_path);
        if !parent_dir.as_os_str().is_empty() && parent_dir != Path::new(".") {
            std::fs::create_dir_all(&parent_dir).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to create audit directory '{}': {e}",
                    parent_dir.display()
                ))
            })?;
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(parent_dir.join("audit.lock"))
            .map_err(|e| SovereignError::Io(format!("failed opening audit lock: {e}")))?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(SovereignError::Unavailable(
                    "audit ledger is in use by the running daemon".to_owned(),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(SovereignError::Io(format!(
                    "failed locking audit ledger: {e}"
                )));
            }
        }
        ensure_key_outside_dir(&key_path, &parent_dir)?;

        let has_existing_data =
            has_existing_ledger_data(&audit_path, &head_path, &anchor_path_for_key(&key_path));
        let loaded_key = match load_existing_key(&key_path) {
            KeyLoadResult::Loaded(k) => Some(k),
            KeyLoadResult::Missing => {
                if has_existing_data {
                    None
                } else {
                    Some(create_and_store_key(&key_path)?)
                }
            }
            KeyLoadResult::Invalid(_) => None,
        };

        let recovery = if let Some(key) = loaded_key.as_ref() {
            recover_audit_tail(&audit_path, &head_path, &key_path, key)
                .map_err(SovereignError::Io)?
        } else {
            None
        };
        let initial_verify = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        let last_mtime_nanos = file_mtime_nanos(&audit_path);

        let (next_seq, last_hash, byte_len, corrupt_reason, corrupt_status) = if initial_verify.ok {
            if initial_verify.checked_events == 0 {
                (0, GENESIS_PREV_HASH.to_string(), 0, None, None)
            } else {
                let head = read_head_file(&head_path).map_err(SovereignError::Io)?;
                (head.event_count, head.last_hash, head.byte_len, None, None)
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
                Some(initial_verify.status),
            )
        };

        let (tx, rx) = mpsc::channel();
        let state = WriterState {
            audit_path: audit_path.clone(),
            head_path: head_path.clone(),
            key_path: key_path.clone(),
            hmac_key: loaded_key,
            file: None,
            next_seq,
            last_hash,
            byte_len,
            last_mtime_nanos,
            corrupt_reason,
            corrupt_status,
        };

        let handle = std::thread::Builder::new()
            .name("sovereign-audit-writer".to_string())
            .spawn(move || writer_loop(state, rx))
            .map_err(|e| {
                SovereignError::Internal(format!("failed to spawn audit writer thread: {e}"))
            })?;

        let log = Self {
            inner: Arc::new(AuditLogInner {
                audit_path,
                head_path,
                key_path,
                _lock_file: lock_file,
                tx: Mutex::new(Some(tx)),
                handle: Mutex::new(Some(handle)),
            }),
        };
        if let Some(recovery) = recovery {
            let mut event = serde_json::json!({
                "kind": "audit_recovered",
                "recovered_events": recovery.recovered_events,
                "from_seq": recovery.from_seq,
                "to_seq": recovery.to_seq,
                "truncated_bytes": recovery.truncated_bytes,
            });
            if let Some(partial_file) = recovery.partial_file {
                event["partial_file"] = serde_json::Value::String(partial_file);
            }
            log.append(event)?;
        }
        Ok(log)
    }

    /// Path to `audit.jsonl`.
    pub fn audit_path(&self) -> &Path {
        &self.inner.audit_path
    }

    /// Path to companion `audit.head`.
    pub fn head_path(&self) -> &Path {
        &self.inner.head_path
    }

    /// Path to external OS-protected HMAC key file.
    pub fn key_path(&self) -> &Path {
        &self.inner.key_path
    }

    /// Path to external high-water anchor checkpoint paired with the HMAC key.
    pub fn anchor_path(&self) -> PathBuf {
        anchor_path_for_key(&self.inner.key_path)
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

    /// Redact credentials from `event`, compute its HMAC-SHA256 chain link, append it to
    /// `audit.jsonl`, atomically update `audit.head`, and return the persisted [`AuditEvent`].
    pub fn append(&self, event: serde_json::Value) -> Result<AuditEvent> {
        let mut records = self.append_batch(vec![event])?;
        records
            .pop()
            .ok_or_else(|| SovereignError::Internal("audit append produced no record".to_owned()))
    }

    /// Redact and append a non-empty batch of events under a single fsync and head checkpoint.
    pub fn append_batch(&self, events: Vec<serde_json::Value>) -> Result<Vec<AuditEvent>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        self.send_cmd(|reply| WriterCmd::AppendBatch { events, reply })?
    }

    /// Verify the full on-disk HMAC chain, external key, and companion `audit.head` checkpoint
    /// through the writer thread.
    pub fn verify(&self) -> Result<AuditVerifyReport> {
        self.send_cmd(|reply| WriterCmd::Verify { reply })
    }

    /// Verify incrementally using the writer thread's verified watermark (`O(1)` when unchanged,
    /// `O(delta)` on tail additions, and falling back/failing on external modification or key loss).
    pub fn verify_incremental(&self) -> Result<AuditVerifyReport> {
        self.send_cmd(|reply| WriterCmd::VerifyIncremental { reply })
    }

    /// Return all recorded [`AuditEvent`] entries with `seq >= since_seq`.
    pub fn events_since(&self, since_seq: u64) -> Result<Vec<AuditEvent>> {
        self.send_cmd(|reply| WriterCmd::EventsSince { since_seq, reply })?
    }

    /// Return up to `limit` most recent [`AuditEvent`] entries with `seq >= since_seq`,
    /// ordered by ascending `seq`. Reads backwards from the end of the file so large
    /// ledgers do not need to be loaded into memory.
    pub fn events_tail(&self, since_seq: u64, limit: usize) -> Result<Vec<AuditEvent>> {
        self.send_cmd(|reply| WriterCmd::EventsTail {
            since_seq,
            limit,
            reply,
        })?
    }
}

fn validate_audit_file_path(audit_path: &Path) -> Result<()> {
    if audit_path.as_os_str().is_empty() {
        return Err(SovereignError::InvalidInput(
            "audit log path cannot be empty".to_string(),
        ));
    }
    if audit_path.is_dir() {
        return Err(SovereignError::InvalidInput(format!(
            "audit log path '{}' is a directory",
            audit_path.display()
        )));
    }
    Ok(())
}

fn audit_parent_dir(audit_path: &Path) -> PathBuf {
    audit_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn has_existing_ledger_data(audit_path: &Path, head_path: &Path, anchor_path: &Path) -> bool {
    if let Ok(meta) = std::fs::metadata(audit_path) {
        if meta.len() > 0 {
            return true;
        }
    }
    if let Ok(head) = read_head_file(head_path) {
        if head.event_count > 0 || head.byte_len > 0 {
            return true;
        }
    } else if head_path.exists() {
        return true;
    }
    anchor_path.exists()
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

fn file_mtime_nanos(path: &Path) -> Option<u128> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

fn writer_loop(mut state: WriterState, rx: Receiver<WriterCmd>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCmd::AppendBatch { events, reply } => {
                let res = handle_append_batch(&mut state, events);
                let _ = reply.send(res);
            }
            WriterCmd::Verify { reply } => {
                let report = verify_audit_files_with_key(
                    &state.audit_path,
                    &state.head_path,
                    &state.key_path,
                );
                let _ = reply.send(report);
            }
            WriterCmd::VerifyIncremental { reply } => {
                let report = handle_verify_incremental(&mut state);
                let _ = reply.send(report);
            }
            WriterCmd::EventsSince { since_seq, reply } => {
                let res = read_events_since_file(&state.audit_path, since_seq);
                let _ = reply.send(res);
            }
            WriterCmd::EventsTail {
                since_seq,
                limit,
                reply,
            } => {
                let res = read_events_tail_file(&state.audit_path, since_seq, limit);
                let _ = reply.send(res);
            }
        }
    }
    if let Some(mut f) = state.file.take() {
        let _ = f.flush();
    }
}

fn handle_verify_incremental(state: &mut WriterState) -> AuditVerifyReport {
    if let Some(ref reason) = state.corrupt_reason {
        let status = state.corrupt_status.unwrap_or_else(|| {
            if reason.starts_with("key_missing") {
                AuditVerifyStatus::KeyMissing
            } else {
                AuditVerifyStatus::Tampered
            }
        });
        return AuditVerifyReport {
            ok: false,
            status,
            checked_events: state.next_seq,
            error: Some(reason.clone()),
        };
    }

    // Always verify external HMAC key presence/readiness (fast stat if key file exists).
    if !state.key_path.is_file() {
        let msg = format!(
            "key_missing: audit HMAC key '{}' is missing",
            state.key_path.display()
        );
        state.corrupt_reason = Some(msg.clone());
        state.corrupt_status = Some(AuditVerifyStatus::KeyMissing);
        return AuditVerifyReport {
            ok: false,
            status: AuditVerifyStatus::KeyMissing,
            checked_events: 0,
            error: Some(msg),
        };
    }
    let Some(key) = state.hmac_key else {
        let report =
            verify_audit_files_with_key(&state.audit_path, &state.head_path, &state.key_path);
        if !report.ok {
            state.corrupt_reason = report.error.clone();
            state.corrupt_status = Some(report.status);
        }
        return report;
    };

    let audit_meta = match std::fs::metadata(&state.audit_path) {
        Ok(m) => Some(m),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::IoError,
                checked_events: state.next_seq,
                error: Some(format!("failed to stat audit log: {e}")),
            };
        }
    };

    if state.next_seq == 0 && state.byte_len == 0 {
        let head_exists = state.head_path.exists();
        let anchor_exists = anchor_path_for_key(&state.key_path).exists();
        if audit_meta.as_ref().is_none_or(|m| m.len() == 0) && !head_exists && !anchor_exists {
            return AuditVerifyReport {
                ok: true,
                status: AuditVerifyStatus::Verified,
                checked_events: 0,
                error: None,
            };
        }
    }

    let Some(meta) = audit_meta else {
        let report =
            verify_audit_files_with_key(&state.audit_path, &state.head_path, &state.key_path);
        if !report.ok {
            state.corrupt_reason = report.error.clone();
            state.corrupt_status = Some(report.status);
        }
        return report;
    };

    let disk_len = meta.len();
    let disk_mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());

    let head = match read_head_file(&state.head_path) {
        Ok(h) => h,
        Err(err) => {
            let msg = format!("tampered: {err}");
            state.corrupt_reason = Some(msg.clone());
            state.corrupt_status = Some(AuditVerifyStatus::Tampered);
            return AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::Tampered,
                checked_events: state.next_seq,
                error: Some(msg),
            };
        }
    };

    let expected_head_mac = compute_head_mac(
        &key,
        head.event_count,
        head.last_seq,
        &head.last_hash,
        head.byte_len,
    );
    if !constant_time_eq_bytes(head.head_mac.as_bytes(), expected_head_mac.as_bytes()) {
        let msg = format!(
            "tampered: audit.head MAC mismatch on '{}'",
            state.head_path.display()
        );
        state.corrupt_reason = Some(msg.clone());
        state.corrupt_status = Some(AuditVerifyStatus::Tampered);
        return AuditVerifyReport {
            ok: false,
            status: AuditVerifyStatus::Tampered,
            checked_events: state.next_seq,
            error: Some(msg),
        };
    }

    let anchor_path = anchor_path_for_key(&state.key_path);
    if anchor_path.exists() {
        match verify_anchor_against_head(&anchor_path, &key, Some(&head)) {
            Ok(()) => {}
            Err(msg) => {
                state.corrupt_reason = Some(msg.clone());
                state.corrupt_status = Some(AuditVerifyStatus::Tampered);
                return AuditVerifyReport {
                    ok: false,
                    status: AuditVerifyStatus::Tampered,
                    checked_events: state.next_seq,
                    error: Some(msg),
                };
            }
        }
    }

    // Fast O(1) steady-state check when neither byte length, mtime, nor audit.head changed.
    if disk_len == state.byte_len
        && disk_mtime == state.last_mtime_nanos
        && head.event_count == state.next_seq
        && head.byte_len == state.byte_len
        && head.last_hash == state.last_hash
        && head.last_seq == state.next_seq.checked_sub(1)
    {
        return AuditVerifyReport {
            ok: true,
            status: AuditVerifyStatus::Verified,
            checked_events: state.next_seq,
            error: None,
        };
    }

    // If only appended cleanly after our verified watermark, verify just the unverified tail.
    if disk_len > state.byte_len && head.event_count >= state.next_seq {
        if let Some(delta_report) = verify_tail_delta(
            &state.audit_path,
            &head,
            &key,
            state.next_seq,
            state.byte_len,
            &state.last_hash,
        ) {
            if delta_report.ok {
                state.next_seq = head.event_count;
                state.last_hash = head.last_hash;
                state.byte_len = head.byte_len;
                state.last_mtime_nanos = disk_mtime;
                return delta_report;
            }
            state.corrupt_reason = delta_report.error.clone();
            state.corrupt_status = Some(delta_report.status);
            return delta_report;
        }
    }

    // Any shrinkage, mtime divergence without growth, or mismatch triggers full verification.
    let report = verify_audit_files_with_key(&state.audit_path, &state.head_path, &state.key_path);
    if !report.ok {
        state.corrupt_reason = report.error.clone();
        state.corrupt_status = Some(report.status);
    }
    report
}

fn verify_tail_delta(
    audit_path: &Path,
    head: &AuditHead,
    key: &[u8; 32],
    start_seq: u64,
    start_byte_len: u64,
    start_prev_hash: &str,
) -> Option<AuditVerifyReport> {
    let mut file = File::open(audit_path).ok()?;
    if file.seek(SeekFrom::Start(start_byte_len)).is_err() {
        return None;
    }

    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut checked = start_seq;
    let mut expected_prev = start_prev_hash.to_owned();
    let mut total_bytes = start_byte_len;

    loop {
        buf.clear();
        let n = match reader.read_until(b'\n', &mut buf) {
            Ok(n) => n,
            Err(e) => {
                return Some(AuditVerifyReport {
                    ok: false,
                    status: AuditVerifyStatus::IoError,
                    checked_events: checked,
                    error: Some(format!("I/O error reading line {}: {e}", checked + 1)),
                });
            }
        };
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        if !buf.ends_with(b"\n") {
            return Some(AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::Tampered,
                checked_events: checked,
                error: Some(format!(
                    "tampered: tail truncation detected: line {} is missing terminating newline",
                    checked + 1
                )),
            });
        }
        let line_bytes = &buf[..buf.len() - 1];
        if line_bytes.is_empty() || line_bytes.ends_with(b"\r") {
            return Some(AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::Tampered,
                checked_events: checked,
                error: Some(format!(
                    "tampered: invalid line framing at line {}",
                    checked + 1
                )),
            });
        }
        let ev: AuditEvent = match serde_json::from_slice(line_bytes) {
            Ok(ev) => ev,
            Err(e) => {
                return Some(AuditVerifyReport {
                    ok: false,
                    status: AuditVerifyStatus::Tampered,
                    checked_events: checked,
                    error: Some(format!(
                        "tampered: corrupt JSON at line {}: {e}",
                        checked + 1
                    )),
                });
            }
        };
        if ev.seq != checked || ev.prev_hash != expected_prev {
            return Some(AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::Tampered,
                checked_events: checked,
                error: Some(format!(
                    "tampered: sequence or prev_hash mismatch at seq {}",
                    ev.seq
                )),
            });
        }
        let computed = hash_audit_event_keyed(key, ev.seq, &ev.ts, &ev.event, &ev.prev_hash);
        if !constant_time_eq_bytes(ev.hash.as_bytes(), computed.as_bytes()) {
            return Some(AuditVerifyReport {
                ok: false,
                status: AuditVerifyStatus::Tampered,
                checked_events: checked,
                error: Some(format!(
                    "tampered: hash mismatch at seq {}: stored '{}', computed '{}'",
                    ev.seq, ev.hash, computed
                )),
            });
        }
        expected_prev = ev.hash;
        checked += 1;
    }

    if checked != head.event_count
        || total_bytes != head.byte_len
        || expected_prev != head.last_hash
        || checked.checked_sub(1) != head.last_seq
    {
        return Some(AuditVerifyReport {
            ok: false,
            status: AuditVerifyStatus::Tampered,
            checked_events: checked,
            error: Some("tampered: tail delta did not match audit.head checkpoint".to_owned()),
        });
    }

    Some(AuditVerifyReport {
        ok: true,
        status: AuditVerifyStatus::Verified,
        checked_events: checked,
        error: None,
    })
}

fn handle_append_batch(
    state: &mut WriterState,
    events: Vec<serde_json::Value>,
) -> Result<Vec<AuditEvent>> {
    if events.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(ref reason) = state.corrupt_reason {
        return Err(SovereignError::PolicyDenied(format!(
            "refusing append to compromised audit ledger: {reason}"
        )));
    }

    let Some(ref key) = state.hmac_key else {
        let msg = format!(
            "key_missing: cannot append without audit HMAC key '{}'",
            state.key_path.display()
        );
        state.corrupt_reason = Some(msg.clone());
        state.corrupt_status = Some(AuditVerifyStatus::KeyMissing);
        return Err(SovereignError::PolicyDenied(msg));
    };

    if !state.key_path.is_file() {
        let msg = format!(
            "key_missing: audit HMAC key '{}' disappeared while ledger was open",
            state.key_path.display()
        );
        state.corrupt_reason = Some(msg.clone());
        state.corrupt_status = Some(AuditVerifyStatus::KeyMissing);
        return Err(SovereignError::PolicyDenied(msg));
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
                state.corrupt_status = Some(AuditVerifyStatus::Tampered);
                return Err(SovereignError::PolicyDenied(msg));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if state.byte_len != 0 || state.next_seq != 0 {
                let msg = "audit log disappeared externally on disk".to_string();
                state.corrupt_reason = Some(msg.clone());
                state.corrupt_status = Some(AuditVerifyStatus::Tampered);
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
                let expected_mac = compute_head_mac(
                    key,
                    head.event_count,
                    head.last_seq,
                    &head.last_hash,
                    head.byte_len,
                );
                if head.event_count != state.next_seq
                    || head.last_seq != Some(state.next_seq - 1)
                    || head.last_hash != state.last_hash
                    || head.byte_len != state.byte_len
                    || !constant_time_eq_bytes(head.head_mac.as_bytes(), expected_mac.as_bytes())
                {
                    let msg = format!(
                        "audit head checkpoint '{}' changed externally while ledger was open",
                        state.head_path.display()
                    );
                    state.corrupt_reason = Some(msg.clone());
                    state.corrupt_status = Some(AuditVerifyStatus::Tampered);
                    return Err(SovereignError::PolicyDenied(msg));
                }
            }
            Err(reason) => {
                let msg = format!(
                    "audit head checkpoint '{}' compromised while ledger was open: {reason}",
                    state.head_path.display()
                );
                state.corrupt_reason = Some(msg.clone());
                state.corrupt_status = Some(AuditVerifyStatus::Tampered);
                return Err(SovereignError::PolicyDenied(msg));
            }
        }
    }

    let mut records = Vec::with_capacity(events.len());
    let mut batch_buf = Vec::new();
    let mut seq = state.next_seq;
    let mut prev_hash = state.last_hash.clone();

    for event in events {
        let redacted = redact_value(&event).sanitized;
        let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let hash = hash_audit_event_keyed(key, seq, &ts, &redacted, &prev_hash);
        let record = AuditEvent {
            seq,
            ts,
            event: redacted,
            prev_hash: prev_hash.clone(),
            hash: hash.clone(),
        };
        let mut line = serde_json::to_string(&record).map_err(|e| {
            SovereignError::Internal(format!("failed to serialize audit event: {e}"))
        })?;
        line.push('\n');
        batch_buf.extend_from_slice(line.as_bytes());
        prev_hash = hash;
        seq += 1;
        records.push(record);
    }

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
        file.write_all(&batch_buf).map_err(|e| {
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

    let new_byte_len = state.byte_len + batch_buf.len() as u64;
    let last_seq = seq - 1;
    let head = AuditHead {
        version: HEAD_SCHEMA_VERSION,
        event_count: seq,
        last_seq: Some(last_seq),
        last_hash: prev_hash.clone(),
        byte_len: new_byte_len,
        head_mac: compute_head_mac(key, seq, Some(last_seq), &prev_hash, new_byte_len),
    };

    write_head_atomic(&state.head_path, &head).map_err(|e| {
        state.corrupt_reason = Some(format!("head checkpoint write failed: {e}"));
        SovereignError::Io(e)
    })?;

    let anchor_path = anchor_path_for_key(&state.key_path);
    let anchor = AuditAnchor {
        version: ANCHOR_SCHEMA_VERSION,
        event_count: seq,
        last_seq: Some(last_seq),
        last_hash: prev_hash.clone(),
        anchor_mac: compute_anchor_mac(key, seq, Some(last_seq), &prev_hash),
    };
    write_anchor_atomic(&anchor_path, &anchor).map_err(|e| {
        state.corrupt_reason = Some(format!("audit anchor checkpoint write failed: {e}"));
        SovereignError::Io(e)
    })?;

    state.next_seq = seq;
    state.last_hash = prev_hash;
    state.byte_len = new_byte_len;
    state.last_mtime_nanos = file_mtime_nanos(&state.audit_path);

    Ok(records)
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

fn is_lower_hex_64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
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
    if !is_lower_hex_64(&head.head_mac) {
        return Err("invalid audit head MAC format".to_string());
    }
    if head.event_count == 0 {
        if head.last_seq.is_some() || head.last_hash != GENESIS_PREV_HASH || head.byte_len != 0 {
            return Err("inconsistent empty audit head checkpoint".to_string());
        }
    } else if head.last_seq != Some(head.event_count - 1) || !is_lower_hex_64(&head.last_hash) {
        return Err("inconsistent non-empty audit head checkpoint".to_string());
    }
    Ok(head)
}

fn write_anchor_atomic(
    anchor_path: &Path,
    anchor: &AuditAnchor,
) -> std::result::Result<(), String> {
    let mut tmp_os = anchor_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    let payload = serde_json::to_vec_pretty(anchor)
        .map_err(|e| format!("failed to serialize audit anchor: {e}"))?;
    {
        let mut tmp = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| format!("failed to open temp anchor '{}': {e}", tmp_path.display()))?;
        tmp.write_all(&payload)
            .map_err(|e| format!("failed to write temp anchor '{}': {e}", tmp_path.display()))?;
        tmp.flush()
            .map_err(|e| format!("failed to flush temp anchor '{}': {e}", tmp_path.display()))?;
        tmp.sync_data()
            .map_err(|e| format!("failed to sync temp anchor '{}': {e}", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, anchor_path).map_err(|e| {
        format!(
            "failed to rename '{}' -> '{}': {e}",
            tmp_path.display(),
            anchor_path.display()
        )
    })?;
    Ok(())
}

fn read_anchor_file(anchor_path: &Path) -> std::result::Result<AuditAnchor, String> {
    let bytes = std::fs::read(anchor_path).map_err(|e| {
        format!(
            "failed to read audit anchor '{}': {e}",
            anchor_path.display()
        )
    })?;
    let anchor: AuditAnchor = serde_json::from_slice(&bytes)
        .map_err(|e| format!("corrupt audit anchor JSON '{}': {e}", anchor_path.display()))?;
    if anchor.version != ANCHOR_SCHEMA_VERSION {
        return Err(format!(
            "unsupported audit anchor schema version {} (expected {ANCHOR_SCHEMA_VERSION})",
            anchor.version
        ));
    }
    if !is_lower_hex_64(&anchor.anchor_mac) {
        return Err("invalid audit anchor MAC format".to_string());
    }
    if anchor.event_count == 0 {
        if anchor.last_seq.is_some() || anchor.last_hash != GENESIS_PREV_HASH {
            return Err("inconsistent empty audit anchor".to_string());
        }
    } else if anchor.last_seq != Some(anchor.event_count - 1) || !is_lower_hex_64(&anchor.last_hash)
    {
        return Err("inconsistent non-empty audit anchor".to_string());
    }
    Ok(anchor)
}

struct StartupTailRecovery {
    recovered_events: u64,
    from_seq: u64,
    to_seq: u64,
    truncated_bytes: u64,
    partial_file: Option<String>,
}

fn verify_audit_prefix(audit_path: &Path, head: &AuditHead, key: &[u8; 32]) -> Result<bool> {
    let file = File::open(audit_path).map_err(|e| {
        SovereignError::Io(format!(
            "failed opening audit log '{}': {e}",
            audit_path.display()
        ))
    })?;
    let mut reader = BufReader::new(file.take(head.byte_len));
    let mut line = Vec::new();
    let mut checked = 0u64;
    let mut total_bytes = 0u64;
    let mut expected_prev = GENESIS_PREV_HASH.to_owned();
    loop {
        line.clear();
        let n = reader
            .read_until(b'\n', &mut line)
            .map_err(|e| SovereignError::Io(format!("failed reading audit prefix: {e}")))?;
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        if !line.ends_with(b"\n") || line.len() < 2 || line[line.len() - 2] == b'\r' {
            return Ok(false);
        }
        let event: AuditEvent = match serde_json::from_slice(&line[..line.len() - 1]) {
            Ok(event) => event,
            Err(_) => return Ok(false),
        };
        if event.seq != checked || event.prev_hash != expected_prev {
            return Ok(false);
        }
        let expected_hash =
            hash_audit_event_keyed(key, event.seq, &event.ts, &event.event, &event.prev_hash);
        if !constant_time_eq_bytes(event.hash.as_bytes(), expected_hash.as_bytes()) {
            return Ok(false);
        }
        checked = match checked.checked_add(1) {
            Some(count) => count,
            None => return Ok(false),
        };
        expected_prev = event.hash;
    }
    Ok(total_bytes == head.byte_len
        && checked == head.event_count
        && checked.checked_sub(1) == head.last_seq
        && expected_prev == head.last_hash)
}

fn save_partial_tail(audit_path: &Path, bytes: &[u8]) -> std::result::Result<String, String> {
    let parent = audit_parent_dir(audit_path);
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for suffix in 0u64.. {
        let name = if suffix == 0 {
            format!("audit.jsonl.partial-{stamp}")
        } else {
            format!("audit.jsonl.partial-{stamp}-{suffix}")
        };
        let path = parent.join(&name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|e| format!("failed writing '{}': {e}", path.display()))?;
                file.sync_all()
                    .map_err(|e| format!("failed syncing '{}': {e}", path.display()))?;
                return Ok(name);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("failed creating '{}': {e}", path.display())),
        }
    }
    unreachable!()
}

fn recover_audit_tail(
    audit_path: &Path,
    head_path: &Path,
    key_path: &Path,
    key: &[u8; 32],
) -> std::result::Result<Option<StartupTailRecovery>, String> {
    let disk_len = match std::fs::metadata(audit_path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "failed to stat audit log '{}': {e}",
                audit_path.display()
            ))
        }
    };
    let head = match read_head_file(head_path) {
        Ok(head) if disk_len > head.byte_len => head,
        _ => return Ok(None),
    };
    let expected_head_mac = compute_head_mac(
        key,
        head.event_count,
        head.last_seq,
        &head.last_hash,
        head.byte_len,
    );
    if !constant_time_eq_bytes(head.head_mac.as_bytes(), expected_head_mac.as_bytes()) {
        return Ok(None);
    }

    let anchor_path = anchor_path_for_key(key_path);
    match std::fs::metadata(&anchor_path) {
        Ok(_) => {
            let anchor = match read_anchor_file(&anchor_path) {
                Ok(anchor) => anchor,
                Err(_) => return Ok(None),
            };
            let expected_anchor_mac =
                compute_anchor_mac(key, anchor.event_count, anchor.last_seq, &anchor.last_hash);
            if !constant_time_eq_bytes(anchor.anchor_mac.as_bytes(), expected_anchor_mac.as_bytes())
                || head.event_count < anchor.event_count
                || (head.event_count == anchor.event_count
                    && (head.last_seq != anchor.last_seq || head.last_hash != anchor.last_hash))
            {
                return Ok(None);
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "failed to stat audit anchor '{}': {e}",
                anchor_path.display()
            ))
        }
    }

    if !verify_audit_prefix(audit_path, &head, key).map_err(|error| error.to_string())? {
        return Ok(None);
    }

    let mut file = File::open(audit_path)
        .map_err(|e| format!("failed opening audit log '{}': {e}", audit_path.display()))?;
    file.seek(SeekFrom::Start(head.byte_len))
        .map_err(|e| format!("failed seeking audit tail: {e}"))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)
        .map_err(|e| format!("failed reading audit tail: {e}"))?;
    if tail.len() as u64 != disk_len - head.byte_len {
        return Ok(None);
    }

    let mut expected_seq = head.event_count;
    let mut expected_prev = head.last_hash.clone();
    let mut complete_len = 0usize;
    let mut complete_count = 0u64;
    let mut partial_slice: Option<&[u8]> = None;
    let mut start = 0usize;
    while start < tail.len() {
        let newline = tail[start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|index| start + index);
        let terminated = newline.is_some();
        let end = newline.unwrap_or(tail.len());
        let line = &tail[start..end];
        let is_final = !terminated || end + 1 == tail.len();
        let event = if line.is_empty() || line.ends_with(b"\r") {
            None
        } else {
            serde_json::from_slice::<AuditEvent>(line).ok()
        };
        let Some(event) = event else {
            if is_final {
                partial_slice = Some(&tail[start..]);
                break;
            }
            return Ok(None);
        };
        if !terminated {
            partial_slice = Some(&tail[start..]);
            break;
        }
        if event.seq != expected_seq || event.prev_hash != expected_prev {
            return Ok(None);
        }
        let expected_hash =
            hash_audit_event_keyed(key, event.seq, &event.ts, &event.event, &event.prev_hash);
        if !constant_time_eq_bytes(event.hash.as_bytes(), expected_hash.as_bytes()) {
            return Ok(None);
        }
        expected_seq = match expected_seq.checked_add(1) {
            Some(seq) => seq,
            None => return Ok(None),
        };
        expected_prev = event.hash;
        complete_count += 1;
        complete_len = end + 1;
        start = end + 1;
    }

    let truncated_bytes = partial_slice.map_or(0, |bytes| bytes.len() as u64);
    let partial_file = if let Some(bytes) = partial_slice {
        Some(save_partial_tail(audit_path, bytes)?)
    } else {
        None
    };
    let new_byte_len = head.byte_len + complete_len as u64;
    if truncated_bytes > 0 {
        let file = OpenOptions::new()
            .write(true)
            .open(audit_path)
            .map_err(|e| format!("failed opening audit log for truncation: {e}"))?;
        file.set_len(new_byte_len)
            .map_err(|e| format!("failed truncating audit tail: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("failed syncing truncated audit log: {e}"))?;
    }

    let new_head = AuditHead {
        version: HEAD_SCHEMA_VERSION,
        event_count: expected_seq,
        last_seq: expected_seq.checked_sub(1),
        last_hash: expected_prev.clone(),
        byte_len: new_byte_len,
        head_mac: compute_head_mac(
            key,
            expected_seq,
            expected_seq.checked_sub(1),
            &expected_prev,
            new_byte_len,
        ),
    };
    write_head_atomic(head_path, &new_head)?;
    let anchor_last_hash = expected_prev.clone();
    let anchor = AuditAnchor {
        version: ANCHOR_SCHEMA_VERSION,
        event_count: expected_seq,
        last_seq: expected_seq.checked_sub(1),
        last_hash: anchor_last_hash.clone(),
        anchor_mac: compute_anchor_mac(
            key,
            expected_seq,
            expected_seq.checked_sub(1),
            &anchor_last_hash,
        ),
    };
    write_anchor_atomic(&anchor_path, &anchor)?;

    Ok(Some(StartupTailRecovery {
        recovered_events: complete_count,
        from_seq: head.event_count,
        to_seq: if complete_count == 0 {
            head.event_count
        } else {
            expected_seq - 1
        },
        truncated_bytes,
        partial_file,
    }))
}

fn verify_anchor_against_head(
    anchor_path: &Path,
    key: &[u8; 32],
    head_opt: Option<&AuditHead>,
) -> std::result::Result<(), String> {
    let anchor = read_anchor_file(anchor_path).map_err(|e| format!("tampered: {e}"))?;
    let expected_mac =
        compute_anchor_mac(key, anchor.event_count, anchor.last_seq, &anchor.last_hash);
    if !constant_time_eq_bytes(anchor.anchor_mac.as_bytes(), expected_mac.as_bytes()) {
        return Err(format!(
            "tampered: external audit anchor MAC mismatch on '{}'",
            anchor_path.display()
        ));
    }
    if anchor.event_count > 0 {
        let Some(head) = head_opt else {
            return Err(format!(
                "tampered: audit ledger/head wiped or empty behind external high-water anchor ({} events expected)",
                anchor.event_count
            ));
        };
        if head.event_count < anchor.event_count {
            return Err(format!(
                "tampered: consistent truncation detected: ledger has {} events behind external high-water anchor ({})",
                head.event_count, anchor.event_count
            ));
        }
        if head.event_count == anchor.event_count
            && (head.last_hash != anchor.last_hash || head.last_seq != anchor.last_seq)
        {
            return Err(
                "tampered: ledger tail diverges from external high-water anchor".to_string(),
            );
        }
    }
    Ok(())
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

fn read_events_tail_file(
    audit_path: &Path,
    since_seq: u64,
    limit: usize,
) -> Result<Vec<AuditEvent>> {
    use std::io::Seek;

    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut file = match File::open(audit_path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(SovereignError::Io(format!(
                "failed to open audit log '{}': {e}",
                audit_path.display()
            )));
        }
    };

    let file_len = file
        .metadata()
        .map_err(|e| {
            SovereignError::Io(format!(
                "failed to stat audit log '{}': {e}",
                audit_path.display()
            ))
        })?
        .len();
    if file_len == 0 {
        return Ok(Vec::new());
    }

    const CHUNK_SIZE: usize = 64 * 1024;
    let mut pos = file_len;
    let mut carry: Vec<u8> = Vec::new();
    let mut events: Vec<AuditEvent> = Vec::with_capacity(limit.min(1024));
    let mut hit_floor = false;

    while pos > 0 && events.len() < limit && !hit_floor {
        let read_len = (pos as usize).min(CHUNK_SIZE);
        pos -= read_len as u64;
        file.seek(std::io::SeekFrom::Start(pos)).map_err(|e| {
            SovereignError::Io(format!(
                "failed seeking audit log '{}': {e}",
                audit_path.display()
            ))
        })?;
        let mut chunk = vec![0u8; read_len];
        std::io::Read::read_exact(&mut file, &mut chunk).map_err(|e| {
            SovereignError::Io(format!(
                "failed reading audit log '{}': {e}",
                audit_path.display()
            ))
        })?;
        if !carry.is_empty() {
            chunk.extend_from_slice(&carry);
            carry.clear();
        }

        let mut end = chunk.len();
        let mut i = chunk.len();
        while i > 0 {
            i -= 1;
            if chunk[i] == b'\n' {
                let line = &chunk[i + 1..end];
                end = i;
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if line.is_empty() {
                    continue;
                }
                let ev: AuditEvent = serde_json::from_slice(line).map_err(|e| {
                    SovereignError::Internal(format!("corrupt audit JSON near tail: {e}"))
                })?;
                if ev.seq < since_seq {
                    hit_floor = true;
                    break;
                }
                events.push(ev);
                if events.len() >= limit {
                    break;
                }
            }
        }
        if !hit_floor && events.len() < limit {
            carry.extend_from_slice(&chunk[..end]);
        }
    }

    if !hit_floor && events.len() < limit && !carry.is_empty() {
        let line = carry.strip_suffix(b"\r").unwrap_or(&carry);
        if !line.is_empty() {
            let ev: AuditEvent = serde_json::from_slice(line).map_err(|e| {
                SovereignError::Internal(format!("corrupt audit JSON at line 1: {e}"))
            })?;
            if ev.seq >= since_seq {
                events.push(ev);
            }
        }
    }

    events.reverse();
    Ok(events)
}

/// Verify an audit ledger directory (`dir/audit.jsonl` + `dir/audit.head`) using the default
/// external HMAC key without opening a writer thread.
pub fn verify_audit_dir(dir: impl AsRef<Path>) -> AuditVerifyReport {
    let dir = dir.as_ref();
    let key_path = default_key_path_for_audit_dir(dir);
    verify_audit_files_with_key(
        &dir.join(AUDIT_LOG_FILENAME),
        &dir.join(AUDIT_HEAD_FILENAME),
        &key_path,
    )
}

/// Verify explicit `audit.jsonl` and `audit.head` paths using the default external HMAC key.
pub fn verify_audit_files(audit_path: &Path, head_path: &Path) -> AuditVerifyReport {
    let parent_dir = audit_parent_dir(audit_path);
    let key_path = default_key_path_for_audit_dir(&parent_dir);
    verify_audit_files_with_key(audit_path, head_path, &key_path)
}

/// Verify explicit `audit.jsonl`, `audit.head`, and external HMAC key paths without mutating files.
pub fn verify_audit_files_with_key(
    audit_path: &Path,
    head_path: &Path,
    key_path: &Path,
) -> AuditVerifyReport {
    let fail_with =
        |status: AuditVerifyStatus, checked_events: u64, msg: String| AuditVerifyReport {
            ok: false,
            status,
            checked_events,
            error: Some(msg),
        };
    let fail = |checked_events: u64, msg: String| {
        fail_with(AuditVerifyStatus::Tampered, checked_events, msg)
    };

    let audit_meta = match std::fs::metadata(audit_path) {
        Ok(m) => {
            if !m.is_file() {
                return fail(
                    0,
                    format!(
                        "tampered: audit path '{}' is not a regular file",
                        audit_path.display()
                    ),
                );
            }
            Some(m)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return fail_with(
                AuditVerifyStatus::IoError,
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
                        "tampered: audit head path '{}' is not a regular file",
                        head_path.display()
                    ),
                );
            }
            match read_head_file(head_path) {
                Ok(h) => Some(h),
                Err(e) => return fail(0, format!("tampered: {e}")),
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return fail_with(
                AuditVerifyStatus::IoError,
                0,
                format!("failed to stat audit head '{}': {e}", head_path.display()),
            );
        }
    };

    let anchor_path = anchor_path_for_key(key_path);
    let anchor_exists = anchor_path.exists();

    let is_empty_uninitialized = audit_meta.as_ref().is_none_or(|m| m.len() == 0)
        && head_opt
            .as_ref()
            .is_none_or(|h| h.event_count == 0 && h.byte_len == 0)
        && !anchor_exists;

    let key = match load_existing_key(key_path) {
        KeyLoadResult::Loaded(k) => Some(k),
        KeyLoadResult::Missing => {
            if is_empty_uninitialized {
                None
            } else {
                return fail_with(
                    AuditVerifyStatus::KeyMissing,
                    0,
                    format!(
                        "key_missing: audit HMAC key '{}' not found",
                        key_path.display()
                    ),
                );
            }
        }
        KeyLoadResult::Invalid(reason) => {
            return fail(
                0,
                format!(
                    "tampered: audit HMAC key '{}' is invalid or unreadable: {reason}",
                    key_path.display()
                ),
            );
        }
    };

    let anchor_opt = if anchor_exists {
        let Some(ref k) = key else {
            return fail_with(
                AuditVerifyStatus::KeyMissing,
                0,
                format!(
                    "key_missing: audit HMAC key '{}' not found for anchor",
                    key_path.display()
                ),
            );
        };
        let anchor = match read_anchor_file(&anchor_path) {
            Ok(a) => a,
            Err(e) => return fail(0, format!("tampered: {e}")),
        };
        let expected_mac =
            compute_anchor_mac(k, anchor.event_count, anchor.last_seq, &anchor.last_hash);
        if !constant_time_eq_bytes(anchor.anchor_mac.as_bytes(), expected_mac.as_bytes()) {
            return fail(
                0,
                format!(
                    "tampered: external audit anchor MAC mismatch on '{}'",
                    anchor_path.display()
                ),
            );
        }
        Some(anchor)
    } else {
        None
    };

    let Some(meta) = audit_meta else {
        if let Some(ref anchor) = anchor_opt {
            if anchor.event_count > 0 {
                return fail(
                    0,
                    format!(
                        "tampered: audit log '{}' was wiped behind external high-water anchor ({} events expected)",
                        audit_path.display(),
                        anchor.event_count
                    ),
                );
            }
        }
        return match head_opt {
            None => AuditVerifyReport {
                ok: true,
                status: AuditVerifyStatus::Verified,
                checked_events: 0,
                error: None,
            },
            Some(head) if head.event_count == 0 && head.byte_len == 0 => AuditVerifyReport {
                ok: true,
                status: AuditVerifyStatus::Verified,
                checked_events: 0,
                error: None,
            },
            Some(head) => fail(
                0,
                format!(
                    "tampered: audit log '{}' is missing while head checkpoint expects {} events ({} bytes)",
                    audit_path.display(),
                    head.event_count,
                    head.byte_len
                ),
            ),
        };
    };

    let disk_len = meta.len();
    if disk_len == 0 {
        if let Some(ref anchor) = anchor_opt {
            if anchor.event_count > 0 {
                return fail(
                    0,
                    format!(
                        "tampered: audit log '{}' is empty (0 bytes) behind external high-water anchor ({} events expected)",
                        audit_path.display(),
                        anchor.event_count
                    ),
                );
            }
        }
        return match head_opt {
            None => AuditVerifyReport {
                ok: true,
                status: AuditVerifyStatus::Verified,
                checked_events: 0,
                error: None,
            },
            Some(head) if head.event_count == 0 && head.byte_len == 0 => AuditVerifyReport {
                ok: true,
                status: AuditVerifyStatus::Verified,
                checked_events: 0,
                error: None,
            },
            Some(head) => fail(
                0,
                format!(
                    "tampered: audit log '{}' is empty (0 bytes) while head checkpoint expects {} events ({} bytes)",
                    audit_path.display(),
                    head.event_count,
                    head.byte_len
                ),
            ),
        };
    }

    let Some(key) = key else {
        return fail_with(
            AuditVerifyStatus::KeyMissing,
            0,
            format!(
                "key_missing: audit HMAC key '{}' not found",
                key_path.display()
            ),
        );
    };

    let Some(head) = head_opt else {
        return fail(
            0,
            format!(
                "tampered: missing companion head checkpoint '{}' for non-empty audit log '{}'",
                head_path.display(),
                audit_path.display()
            ),
        );
    };

    let file = match File::open(audit_path) {
        Ok(f) => f,
        Err(e) => {
            return fail_with(
                AuditVerifyStatus::IoError,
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
                return fail_with(
                    AuditVerifyStatus::IoError,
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
                    "tampered: tail truncation detected: line {} is missing terminating newline",
                    checked_events + 1
                ),
            );
        }

        let line_bytes = &buf[..buf.len() - 1];
        if line_bytes.is_empty() {
            return fail(
                checked_events,
                format!(
                    "tampered: corrupt empty line at line {}",
                    checked_events + 1
                ),
            );
        }
        if line_bytes.ends_with(b"\r") {
            return fail(
                checked_events,
                format!(
                    "tampered: unexpected CRLF line ending at line {} (expected canonical LF)",
                    checked_events + 1
                ),
            );
        }

        let ev: AuditEvent = match serde_json::from_slice(line_bytes) {
            Ok(ev) => ev,
            Err(e) => {
                return fail(
                    checked_events,
                    format!("tampered: corrupt JSON at line {}: {e}", checked_events + 1),
                );
            }
        };

        if ev.seq != checked_events {
            return fail(
                checked_events,
                format!(
                    "tampered: sequence mismatch at line {}: found seq {}, expected {} (possible deletion or reordering)",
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
                    "tampered: prev_hash mismatch at seq {}: expected '{}', found '{}'",
                    ev.seq, expected_prev_hash, ev.prev_hash
                ),
            );
        }

        let computed_hash = hash_audit_event_keyed(&key, ev.seq, &ev.ts, &ev.event, &ev.prev_hash);
        if !constant_time_eq_bytes(ev.hash.as_bytes(), computed_hash.as_bytes()) {
            return fail(
                checked_events,
                format!(
                    "tampered: hash mismatch at seq {}: stored '{}', computed '{}'",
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
                "tampered: tail truncation or head count mismatch: audit log has {} events, head checkpoint expects {}",
                checked_events, head.event_count
            ),
        );
    }

    if total_bytes != head.byte_len || disk_len != head.byte_len {
        return fail(
            checked_events,
            format!(
                "tampered: tail truncation or byte length mismatch: audit log has {} bytes, head checkpoint expects {} bytes",
                total_bytes, head.byte_len
            ),
        );
    }

    if expected_prev_hash != head.last_hash {
        return fail(
            checked_events,
            format!(
                "tampered: head last_hash mismatch: log tail hash '{}', head checkpoint '{}'",
                expected_prev_hash, head.last_hash
            ),
        );
    }

    if checked_events.checked_sub(1) != head.last_seq {
        return fail(
            checked_events,
            format!(
                "tampered: head last_seq mismatch: log last seq {:?}, head checkpoint {:?}",
                checked_events.checked_sub(1),
                head.last_seq
            ),
        );
    }

    let expected_head_mac = compute_head_mac(
        &key,
        head.event_count,
        head.last_seq,
        &head.last_hash,
        head.byte_len,
    );
    if !constant_time_eq_bytes(head.head_mac.as_bytes(), expected_head_mac.as_bytes()) {
        return fail(
            checked_events,
            format!(
                "tampered: audit.head HMAC verification failed on '{}'",
                head_path.display()
            ),
        );
    }

    if let Some(ref anchor) = anchor_opt {
        if checked_events < anchor.event_count {
            return fail(
                checked_events,
                format!(
                    "tampered: consistent truncation detected: log has {} events behind external high-water anchor ({})",
                    checked_events, anchor.event_count
                ),
            );
        }
        if checked_events == anchor.event_count
            && (expected_prev_hash != anchor.last_hash
                || checked_events.checked_sub(1) != anchor.last_seq)
        {
            return fail(
                checked_events,
                "tampered: log tail diverges from external high-water anchor".to_string(),
            );
        }
    }

    AuditVerifyReport {
        ok: true,
        status: AuditVerifyStatus::Verified,
        checked_events,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_audit_dir(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "sovereign-safety-audit-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        let key_dir = root.join("keys");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&key_dir).unwrap();
        let key_path = key_dir.join("audit.key");
        (root, data_dir, key_path)
    }

    fn seeded_audit(label: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, AuditHead) {
        let (root, dir, key_path) = temp_audit_dir(label);
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        log.append(serde_json::json!({"kind": "seed"})).unwrap();
        drop(log);
        let head = read_head_file(&head_path).unwrap();
        (root, audit_path, head_path, key_path, head)
    }

    fn signed_test_line(
        key: &[u8; 32],
        seq: u64,
        prev_hash: &str,
        event: serde_json::Value,
    ) -> Vec<u8> {
        let ts = "2026-12-14T12:00:00.000Z";
        let record = AuditEvent {
            seq,
            ts: ts.to_owned(),
            hash: hash_audit_event_keyed(key, seq, ts, &event, prev_hash),
            event,
            prev_hash: prev_hash.to_owned(),
        };
        let mut bytes = serde_json::to_vec(&record).unwrap();
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn writer_lock_excludes_second_writer_but_allows_read_only_verify() {
        let (root, dir, _) = temp_audit_dir("lock");
        let first = AuditLog::open(&dir).unwrap();
        first.append(serde_json::json!({"kind": "test"})).unwrap();

        let err = AuditLog::open(&dir).expect_err("second writer must fail");
        assert!(err
            .to_string()
            .contains("audit ledger is in use by the running daemon"));
        assert!(verify_audit_dir(&dir).ok);

        drop(first);
        let reopened = AuditLog::open(&dir).unwrap();
        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    fn unkeyed_sha256_event(
        seq: u64,
        ts: &str,
        event: &serde_json::Value,
        prev_hash: &str,
    ) -> String {
        let canonical_event = canonical_json(event);
        let payload = format!("{prev_hash}|{seq}|{ts}|{canonical_event}");
        let mut h = Sha256::new();
        h.update(payload.as_bytes());
        hex::encode(h.finalize())
    }

    #[test]
    fn hmac_sha256_matches_rfc4231_test_vectors() {
        // RFC 4231 Test Case 1
        let k1 = [0x0bu8; 20];
        let d1 = b"Hi There";
        assert_eq!(
            hex::encode(hmac_sha256(&k1, d1)),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );

        // RFC 4231 Test Case 2
        let k2 = b"Jefe";
        let d2 = b"what do ya want for nothing?";
        assert_eq!(
            hex::encode(hmac_sha256(k2, d2)),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        // RFC 4231 Test Case 3
        let k3 = [0xaau8; 20];
        let d3 = [0xddu8; 50];
        assert_eq!(
            hex::encode(hmac_sha256(&k3, &d3)),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );
    }

    #[test]
    fn clean_empty_and_populated_verification_with_external_key() {
        let (root, dir, key_path) = temp_audit_dir("clean");
        {
            let log =
                AuditLog::open_with_key_file(dir.join(AUDIT_LOG_FILENAME), &key_path).unwrap();
            assert!(!log.key_path().starts_with(&dir));
            assert!(log.key_path().is_file());

            let empty_report = log.verify().unwrap();
            assert!(empty_report.ok);
            assert_eq!(empty_report.status, AuditVerifyStatus::Verified);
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
            assert_eq!(report.status, AuditVerifyStatus::Verified);
            assert_eq!(report.checked_events, 2);
            assert!(report.error.is_none());

            let inc = log.verify_incremental().unwrap();
            assert!(inc.ok);
            assert_eq!(inc.checked_events, 2);

            let all = log.events_since(0).unwrap();
            assert_eq!(all.len(), 2);
            let since_1 = log.events_since(1).unwrap();
            assert_eq!(since_1.len(), 1);
            assert_eq!(since_1[0].seq, 1);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_recovers_a_complete_signed_extra_line() {
        let (root, audit_path, _head_path, key_path, head) = seeded_audit("recover-complete");
        let key = match load_existing_key(&key_path) {
            KeyLoadResult::Loaded(key) => key,
            other => panic!("expected loaded key, got {other:?}"),
        };
        let extra = signed_test_line(
            &key,
            head.event_count,
            &head.last_hash,
            serde_json::json!({"kind": "extra"}),
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&audit_path)
            .unwrap()
            .write_all(&extra)
            .unwrap();

        let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        let report = log.verify().unwrap();
        assert!(report.ok, "{:?}", report.error);
        assert_eq!(report.checked_events, head.event_count + 2);
        let events = log.events_since(head.event_count).unwrap();
        assert_eq!(events[0].event["kind"], "extra");
        assert_eq!(events[1].event["kind"], "audit_recovered");
        assert_eq!(events[1].event["recovered_events"], 1);
        drop(log);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn startup_archives_partial_trailing_lines_byte_for_byte() {
        for (label, partial) in [
            ("recover-partial-no-newline", b"{\"cut\":".as_slice()),
            ("recover-partial-json", b"not-json\n".as_slice()),
        ] {
            let (root, audit_path, _head_path, key_path, head) = seeded_audit(label);
            let prefix = std::fs::read(&audit_path).unwrap();
            std::fs::OpenOptions::new()
                .append(true)
                .open(&audit_path)
                .unwrap()
                .write_all(partial)
                .unwrap();

            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            assert!(log.verify().unwrap().ok);
            let recovered = log.events_since(head.event_count).unwrap();
            assert_eq!(recovered.len(), 1);
            let event = &recovered[0].event;
            assert_eq!(event["kind"], "audit_recovered");
            assert_eq!(event["recovered_events"], 0);
            assert_eq!(event["truncated_bytes"], partial.len() as u64);
            let partial_name = event["partial_file"].as_str().unwrap();
            let saved = audit_path.parent().unwrap().join(partial_name);
            assert_eq!(std::fs::read(saved).unwrap(), partial);
            let recovered_log = std::fs::read(&audit_path).unwrap();
            assert!(recovered_log.starts_with(&prefix));
            assert!(!recovered_log
                .windows(partial.len())
                .any(|part| part == partial));
            drop(log);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn startup_refuses_invalid_complete_extra_lines_without_mutation() {
        for (label, kind) in [
            ("recover-tamper-hash", "hash"),
            ("recover-tamper-chain", "chain"),
            ("recover-tamper-sequence", "sequence"),
        ] {
            let (root, audit_path, head_path, key_path, head) = seeded_audit(label);
            let key = match load_existing_key(&key_path) {
                KeyLoadResult::Loaded(key) => key,
                other => panic!("expected loaded key, got {other:?}"),
            };
            let (seq, prev_hash) = match kind {
                "chain" => (head.event_count, "f".repeat(64)),
                "sequence" => (head.event_count + 1, head.last_hash.clone()),
                _ => (head.event_count, head.last_hash.clone()),
            };
            let mut extra =
                signed_test_line(&key, seq, &prev_hash, serde_json::json!({"kind": "extra"}));
            if kind == "hash" {
                let mut value: serde_json::Value =
                    serde_json::from_slice(&extra[..extra.len() - 1]).unwrap();
                value["event"]["kind"] = serde_json::json!("modified");
                extra = serde_json::to_vec(&value).unwrap();
                extra.push(b'\n');
            }
            std::fs::OpenOptions::new()
                .append(true)
                .open(&audit_path)
                .unwrap()
                .write_all(&extra)
                .unwrap();
            let original_audit = std::fs::read(&audit_path).unwrap();
            let original_head = std::fs::read(&head_path).unwrap();

            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            let report = log.verify().unwrap();
            assert!(!report.ok);
            assert_eq!(report.status, AuditVerifyStatus::Tampered);
            assert_eq!(std::fs::read(&audit_path).unwrap(), original_audit);
            assert_eq!(std::fs::read(&head_path).unwrap(), original_head);
            drop(log);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn startup_refuses_bad_head_mac_without_rolling_forward() {
        let (root, audit_path, head_path, key_path, head) = seeded_audit("recover-bad-head-mac");
        let key = match load_existing_key(&key_path) {
            KeyLoadResult::Loaded(key) => key,
            other => panic!("expected loaded key, got {other:?}"),
        };
        let extra = signed_test_line(
            &key,
            head.event_count,
            &head.last_hash,
            serde_json::json!({"kind": "extra"}),
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&audit_path)
            .unwrap()
            .write_all(&extra)
            .unwrap();
        let mut bad_head = head;
        bad_head.head_mac = "0".repeat(64);
        if bad_head.head_mac
            == compute_head_mac(
                &key,
                bad_head.event_count,
                bad_head.last_seq,
                &bad_head.last_hash,
                bad_head.byte_len,
            )
        {
            bad_head.head_mac = "1".repeat(64);
        }
        write_head_atomic(&head_path, &bad_head).unwrap();
        let original_audit = std::fs::read(&audit_path).unwrap();
        let original_head = std::fs::read(&head_path).unwrap();

        let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        assert_eq!(log.verify().unwrap().status, AuditVerifyStatus::Tampered);
        assert_eq!(std::fs::read(&audit_path).unwrap(), original_audit);
        assert_eq!(std::fs::read(&head_path).unwrap(), original_head);
        drop(log);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn startup_recovery_is_idempotent_across_restarts() {
        let (root, audit_path, _head_path, key_path, head) = seeded_audit("recover-idempotent");
        let key = match load_existing_key(&key_path) {
            KeyLoadResult::Loaded(key) => key,
            other => panic!("expected loaded key, got {other:?}"),
        };
        let extra = signed_test_line(
            &key,
            head.event_count,
            &head.last_hash,
            serde_json::json!({"kind": "extra"}),
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&audit_path)
            .unwrap()
            .write_all(&extra)
            .unwrap();

        let first = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        assert!(first.verify().unwrap().ok);
        drop(first);
        let recovered_bytes = std::fs::read(&audit_path).unwrap();
        let second = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        assert!(second.verify().unwrap().ok);
        assert_eq!(std::fs::read(&audit_path).unwrap(), recovered_bytes);
        assert_eq!(
            second
                .events_since(0)
                .unwrap()
                .iter()
                .filter(|event| event.event["kind"] == "audit_recovered")
                .count(),
            1
        );
        drop(second);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_key_inside_audit_dir_and_distinguishes_key_missing_from_tampered() {
        let (root, dir, key_path) = temp_audit_dir("key-missing");
        let inside_err =
            AuditLog::open_with_key_file(dir.join(AUDIT_LOG_FILENAME), dir.join("audit.key"))
                .unwrap_err();
        assert!(matches!(inside_err, SovereignError::PolicyDenied(_)));

        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            log.append(serde_json::json!({"kind": "boot"})).unwrap();
            log.append(serde_json::json!({"kind": "search"})).unwrap();
            assert!(log.verify().unwrap().ok);

            // Deleting key file while open -> verify() & verify_incremental() report KeyMissing
            std::fs::remove_file(&key_path).unwrap();
            let rep = log.verify().unwrap();
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::KeyMissing);
            assert!(rep.error.as_deref().unwrap_or("").contains("key_missing"));

            let inc = log.verify_incremental().unwrap();
            assert!(!inc.ok);
            assert_eq!(inc.status, AuditVerifyStatus::KeyMissing);

            let append_err = log
                .append(serde_json::json!({"kind": "after"}))
                .unwrap_err();
            assert!(matches!(append_err, SovereignError::PolicyDenied(_)));
        }

        // Reopening with missing key MUST NOT regenerate a new key over existing events!
        {
            let reopened = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            assert!(!key_path.exists());
            let rep = reopened.verify().unwrap();
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::KeyMissing);
            let append_err = reopened
                .append(serde_json::json!({"kind": "blocked"}))
                .unwrap_err();
            assert!(matches!(append_err, SovereignError::PolicyDenied(_)));
        }

        // Corrupting the key file reports Tampered (not KeyMissing)
        std::fs::write(&key_path, b"corrupted-not-a-dpapi-or-raw-key").unwrap();
        let corrupt_rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!corrupt_rep.ok);
        assert_eq!(corrupt_rep.status, AuditVerifyStatus::Tampered);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn forged_unkeyed_or_recomputed_chain_fails_verification() {
        let (root, dir, key_path) = temp_audit_dir("forged");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);

        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            log.append(serde_json::json!({"kind": "boot"})).unwrap();
            log.append(serde_json::json!({"kind": "tool_call", "tool": "read_file"}))
                .unwrap();
        }

        // Attacker overwrites audit.jsonl AND audit.head with a fully consistent UNKEYED SHA-256 chain
        let ev0_val = serde_json::json!({"kind": "forged_boot"});
        let ev0_hash =
            unkeyed_sha256_event(0, "2026-11-25T10:00:00.000Z", &ev0_val, GENESIS_PREV_HASH);
        let ev0 = AuditEvent {
            seq: 0,
            ts: "2026-11-25T10:00:00.000Z".to_owned(),
            event: ev0_val,
            prev_hash: GENESIS_PREV_HASH.to_owned(),
            hash: ev0_hash.clone(),
        };
        let line0 = serde_json::to_string(&ev0).unwrap();
        let payload = format!("{line0}\n");
        std::fs::write(&audit_path, payload.as_bytes()).unwrap();
        let forged_head = AuditHead {
            version: HEAD_SCHEMA_VERSION,
            event_count: 1,
            last_seq: Some(0),
            last_hash: ev0_hash.clone(),
            byte_len: payload.len() as u64,
            head_mac: "0".repeat(64),
        };
        write_head_atomic(&head_path, &forged_head).unwrap();

        let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!rep.ok);
        assert_eq!(rep.status, AuditVerifyStatus::Tampered);
        assert!(rep.error.as_deref().unwrap_or("").contains("hash mismatch"));

        // Attacker recomputes chain with a wrong 32-byte key -> still fails verification
        let wrong_key = [0x42u8; 32];
        let ev_wrong_val = serde_json::json!({"kind": "forged_with_wrong_key"});
        let wrong_hash = hash_audit_event_keyed(
            &wrong_key,
            0,
            "2026-11-25T10:00:00.000Z",
            &ev_wrong_val,
            GENESIS_PREV_HASH,
        );
        let ev_wrong = AuditEvent {
            seq: 0,
            ts: "2026-11-25T10:00:00.000Z".to_owned(),
            event: ev_wrong_val,
            prev_hash: GENESIS_PREV_HASH.to_owned(),
            hash: wrong_hash.clone(),
        };
        let wrong_payload = format!("{}\n", serde_json::to_string(&ev_wrong).unwrap());
        std::fs::write(&audit_path, wrong_payload.as_bytes()).unwrap();
        let wrong_head = AuditHead {
            version: HEAD_SCHEMA_VERSION,
            event_count: 1,
            last_seq: Some(0),
            last_hash: wrong_hash.clone(),
            byte_len: wrong_payload.len() as u64,
            head_mac: compute_head_mac(
                &wrong_key,
                1,
                Some(0),
                &wrong_hash,
                wrong_payload.len() as u64,
            ),
        };
        write_head_atomic(&head_path, &wrong_head).unwrap();

        let wrong_rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!wrong_rep.ok);
        assert_eq!(wrong_rep.status, AuditVerifyStatus::Tampered);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incremental_verify_is_fast_with_10k_events_and_catches_in_place_edit() {
        use std::io::BufWriter;

        let (root, dir, key_path) = temp_audit_dir("inc-10k");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);

        let key = create_and_store_key(&key_path).unwrap();
        let total_initial = 10_000u64;
        let mut prev_hash = GENESIS_PREV_HASH.to_owned();
        let mut byte_len = 0u64;
        {
            let file = File::create(&audit_path).unwrap();
            let mut writer = BufWriter::new(file);
            let ts = "2026-11-25T10:00:00.000Z";
            for seq in 0..total_initial {
                let ev_val = serde_json::json!({"seq_hint": seq});
                let hash = hash_audit_event_keyed(&key, seq, ts, &ev_val, &prev_hash);
                let rec = AuditEvent {
                    seq,
                    ts: ts.to_owned(),
                    event: ev_val,
                    prev_hash: prev_hash.clone(),
                    hash: hash.clone(),
                };
                let mut line = serde_json::to_string(&rec).unwrap();
                line.push('\n');
                writer.write_all(line.as_bytes()).unwrap();
                byte_len += line.len() as u64;
                prev_hash = hash;
            }
            writer.flush().unwrap();
        }
        write_head_atomic(
            &head_path,
            &AuditHead {
                version: HEAD_SCHEMA_VERSION,
                event_count: total_initial,
                last_seq: Some(total_initial - 1),
                last_hash: prev_hash.clone(),
                byte_len,
                head_mac: compute_head_mac(
                    &key,
                    total_initial,
                    Some(total_initial - 1),
                    &prev_hash,
                    byte_len,
                ),
            },
        )
        .unwrap();

        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            let mut samples_ms = Vec::with_capacity(20);
            for _ in 0..20 {
                let start = std::time::Instant::now();
                let inc = log.verify_incremental().unwrap();
                let elapsed = start.elapsed();
                assert!(inc.ok);
                assert_eq!(inc.checked_events, total_initial);
                samples_ms.push(elapsed.as_secs_f64() * 1000.0);
            }
            samples_ms.sort_by(|a, b| a.total_cmp(b));
            let p95_ms = samples_ms[18];
            assert!(
                p95_ms < 50.0,
                "10k verify_incremental p95 should be < 50 ms, got {p95_ms:.2} ms"
            );

            // Live tail append keeps incremental verify fast on delta
            log.append(serde_json::json!({"seq_hint": total_initial}))
                .unwrap();
            let after_append = log.verify_incremental().unwrap();
            assert!(after_append.ok);
            assert_eq!(after_append.checked_events, total_initial + 1);

            // External in-place edit preserving exact byte length ("seq_hint" -> "bad_hint")
            std::thread::sleep(std::time::Duration::from_millis(20));
            let original = std::fs::read_to_string(&audit_path).unwrap();
            let modified = original.replacen("seq_hint", "bad_hint", 1);
            assert_eq!(original.len(), modified.len());
            std::fs::write(&audit_path, modified).unwrap();

            let caught = log.verify_incremental().unwrap();
            assert!(!caught.ok);
            assert_eq!(caught.status, AuditVerifyStatus::Tampered);
        }

        // Verify raw key file permissions on Unix if applicable
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn redacts_secrets_before_hashing_and_disk_persistence() {
        let (root, dir, key_path) = temp_audit_dir("redact");
        let secret_api_key = "sk-proj-SECRETKEY998877665544332211";
        let secret_password = "SUPER_SECRET_DB_PASSWORD_XYZ";
        let secret_bearer = "Bearer SECRET_TOKEN_ABCDEF1234567890";

        {
            let log =
                AuditLog::open_with_key_file(dir.join(AUDIT_LOG_FILENAME), &key_path).unwrap();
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
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reloads_across_restarts_with_monotonic_seq() {
        let (root, dir, key_path) = temp_audit_dir("restart");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        let last_hash_run1;
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            let e0 = log.append(serde_json::json!({"step": 0})).unwrap();
            let e1 = log.append(serde_json::json!({"step": 1})).unwrap();
            assert_eq!(e0.seq, 0);
            assert_eq!(e1.seq, 1);
            last_hash_run1 = e1.hash.clone();
        }

        // Reopen on the same directory and same key
        {
            let log2 = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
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

        let standalone = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(standalone.ok);
        assert_eq!(standalone.checked_events, 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_mid_file_tampering_deletion_and_json_corruption() {
        let (root, dir, key_path) = temp_audit_dir("tamper");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            log.append(serde_json::json!({"step": 0})).unwrap();
            log.append(serde_json::json!({"step": 1})).unwrap();
            log.append(serde_json::json!({"step": 2})).unwrap();
        }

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

            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
            assert!(rep.error.as_deref().unwrap_or("").contains("hash mismatch"));
        }

        // 2. Mid-file line deletion
        {
            let deleted = format!("{}\n{}\n", lines[0], lines[2]);
            std::fs::write(&audit_path, deleted).unwrap();
            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
        }

        // 3. Corrupt JSON mid-file
        {
            let corrupt = format!("{}\n{{broken json\n{}\n", lines[0], lines[2]);
            std::fs::write(&audit_path, corrupt).unwrap();
            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
            assert!(rep.error.as_deref().unwrap_or("").contains("corrupt JSON"));
        }

        // Reopening compromised ledger fails closed on append while still reporting verify error
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            assert!(!log.verify().unwrap().ok);
            let err = log.append(serde_json::json!({"step": 3})).unwrap_err();
            assert!(matches!(err, SovereignError::PolicyDenied(_)));
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_tail_truncation_whole_lines_partial_line_and_full_wipe() {
        let (root, dir, key_path) = temp_audit_dir("tail-trunc");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            log.append(serde_json::json!({"step": 0})).unwrap();
            log.append(serde_json::json!({"step": 1})).unwrap();
            log.append(serde_json::json!({"step": 2})).unwrap();
        }

        let original = std::fs::read(&audit_path).unwrap();
        let original_text = String::from_utf8(original.clone()).unwrap();
        let lines: Vec<&str> = original_text.lines().collect();

        // 1. Tail truncation removing the final complete event
        {
            let truncated = format!("{}\n{}\n", lines[0], lines[1]);
            std::fs::write(&audit_path, truncated).unwrap();
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            let rep = log.verify().unwrap();
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
            assert_eq!(rep.checked_events, 2);
            assert!(rep
                .error
                .as_deref()
                .unwrap_or("")
                .contains("tail truncation"));
        }

        // 2. Partial-line tail truncation
        {
            let partial = &original[..original.len() - 5];
            std::fs::write(&audit_path, partial).unwrap();
            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
        }

        // 3. Full truncation to 0 bytes
        {
            std::fs::write(&audit_path, b"").unwrap();
            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
            assert!(rep.error.as_deref().unwrap_or("").contains("empty"));
        }

        // 4. Deleting audit.head while audit.jsonl is non-empty
        {
            std::fs::write(&audit_path, &original).unwrap();
            std::fs::remove_file(&head_path).unwrap();
            let rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
            assert!(!rep.ok);
            assert_eq!(rep.status, AuditVerifyStatus::Tampered);
            assert!(rep.error.as_deref().unwrap_or("").contains("head"));
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_appends_through_single_writer_keep_strict_monotonic_seq() {
        let (root, dir, key_path) = temp_audit_dir("concurrent");
        {
            let log =
                AuditLog::open_with_key_file(dir.join(AUDIT_LOG_FILENAME), &key_path).unwrap();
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
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn supports_paths_with_spaces_custom_file_and_detects_tampered_head() {
        let (root, base, key_path) = temp_audit_dir("space dir test");
        let custom_jsonl = base.join("custom audit.jsonl");
        let head_path = base.join("custom audit.head");
        {
            let log = AuditLog::open_with_key_file(&custom_jsonl, &key_path).unwrap();
            assert_eq!(log.head_path(), head_path);
            let e0 = log.append(serde_json::json!({"ok": true})).unwrap();
            let e1 = log.append(serde_json::json!({"ok": true})).unwrap();
            assert_eq!(e0.seq, 0);
            assert_eq!(e1.seq, 1);
            assert!(log.verify().unwrap().ok);
        }

        let mut head = read_head_file(&head_path).unwrap();
        head.last_hash = "f".repeat(64);
        std::fs::write(&head_path, serde_json::to_vec_pretty(&head).unwrap()).unwrap();

        let rep = verify_audit_files_with_key(&custom_jsonl, &head_path, &key_path);
        assert!(!rep.ok);
        assert_eq!(rep.status, AuditVerifyStatus::Tampered);
        assert!(rep.error.as_deref().unwrap_or("").contains("last_hash"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_invalid_paths_and_fails_closed_if_head_deleted_while_open() {
        let empty_err = AuditLog::open_file("").unwrap_err();
        assert!(matches!(empty_err, SovereignError::InvalidInput(_)));

        let (root, dir, key_path) = temp_audit_dir("live-head");
        let dir_err = AuditLog::open_file(&dir).unwrap_err();
        assert!(matches!(dir_err, SovereignError::InvalidInput(_)));

        {
            let log =
                AuditLog::open_with_key_file(dir.join(AUDIT_LOG_FILENAME), &key_path).unwrap();
            log.append(serde_json::json!({"float": 1.5, "nested": {"z": 2, "a": 1}}))
                .unwrap();
            assert!(log.verify().unwrap().ok);

            std::fs::remove_file(log.head_path()).unwrap();
            let append_err = log.append(serde_json::json!({"step": 1})).unwrap_err();
            assert!(matches!(append_err, SovereignError::PolicyDenied(_)));
            assert!(!log.verify().unwrap().ok);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_open_uses_external_dpapi_or_0600_key_outside_data_dir() {
        let (root, dir, _) = temp_audit_dir("default-key");
        let key_path = default_key_path_for_audit_dir(&dir);
        assert!(!key_path.starts_with(&dir));

        {
            let log = AuditLog::open(&dir).unwrap();
            log.append(serde_json::json!({"kind": "default_key_test"}))
                .unwrap();
            assert!(log.verify().unwrap().ok);
            assert!(verify_audit_dir(&dir).ok);
        }

        let _ = std::fs::remove_file(anchor_path_for_key(&key_path));
        let _ = std::fs::remove_file(&key_path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_consistent_truncation_with_rewritten_head_and_wiped_files_with_kept_key() {
        let (root, dir, key_path) = temp_audit_dir("anchor-tamper");
        let audit_path = dir.join(AUDIT_LOG_FILENAME);
        let head_path = dir.join(AUDIT_HEAD_FILENAME);
        let anchor_path = anchor_path_for_key(&key_path);

        let lines: Vec<String>;
        let events: Vec<AuditEvent>;
        {
            let log = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
            let e0 = log.append(serde_json::json!({"step": 0})).unwrap();
            let e1 = log.append(serde_json::json!({"step": 1})).unwrap();
            let e2 = log.append(serde_json::json!({"step": 2})).unwrap();
            events = vec![e0, e1, e2];
            assert!(anchor_path.is_file());
            let raw = std::fs::read_to_string(&audit_path).unwrap();
            lines = raw.lines().map(ToString::to_string).collect();
            assert_eq!(lines.len(), 3);
        }

        // Case A: Attacker drops event 2 and rewrites a consistent AuditHead matching 2 events.
        // Even with matching log lines/hashes/head fields, both head_mac and external anchor catch it!
        let trunc_payload = format!("{}\n{}\n", lines[0], lines[1]);
        std::fs::write(&audit_path, trunc_payload.as_bytes()).unwrap();
        let rewritten_head = AuditHead {
            version: HEAD_SCHEMA_VERSION,
            event_count: 2,
            last_seq: Some(1),
            last_hash: events[1].hash.clone(),
            byte_len: trunc_payload.len() as u64,
            head_mac: "a".repeat(64),
        };
        write_head_atomic(&head_path, &rewritten_head).unwrap();

        let trunc_rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!trunc_rep.ok);
        assert_eq!(trunc_rep.status, AuditVerifyStatus::Tampered);

        // Even if an attacker had captured an authentic signed v2 head at seq=1 before event 2,
        // the external high-water anchor catches consistent rollback to event count=2!
        let KeyLoadResult::Loaded(key) = load_existing_key(&key_path) else {
            panic!("key missing");
        };
        let rolled_back_head = AuditHead {
            version: HEAD_SCHEMA_VERSION,
            event_count: 2,
            last_seq: Some(1),
            last_hash: events[1].hash.clone(),
            byte_len: trunc_payload.len() as u64,
            head_mac: compute_head_mac(
                &key,
                2,
                Some(1),
                &events[1].hash,
                trunc_payload.len() as u64,
            ),
        };
        write_head_atomic(&head_path, &rolled_back_head).unwrap();
        let rollback_rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!rollback_rep.ok);
        assert_eq!(rollback_rep.status, AuditVerifyStatus::Tampered);
        assert!(rollback_rep
            .error
            .as_deref()
            .unwrap_or("")
            .contains("high-water anchor"));

        // Case B: Attacker wipes both audit.jsonl and audit.head while key stays on disk -> Tampered!
        std::fs::remove_file(&audit_path).unwrap();
        std::fs::remove_file(&head_path).unwrap();
        let wiped_rep = verify_audit_files_with_key(&audit_path, &head_path, &key_path);
        assert!(!wiped_rep.ok);
        assert_eq!(wiped_rep.status, AuditVerifyStatus::Tampered);

        let reopened = AuditLog::open_with_key_file(&audit_path, &key_path).unwrap();
        let err = reopened
            .append(serde_json::json!({"after_wipe": true}))
            .unwrap_err();
        assert!(matches!(err, SovereignError::PolicyDenied(_)));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn events_tail_reads_recent_entries_in_order_across_chunks() {
        let root = std::env::temp_dir().join(format!(
            "maos_audit_tail_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let log = AuditLog::open(&root).unwrap();
        assert!(log.events_tail(0, 10).unwrap().is_empty());

        // Write > 64 KiB so backward chunked seeking crosses a chunk boundary.
        let pad = "x".repeat(600);
        for i in 0..140u64 {
            log.append(serde_json::json!({ "kind": "tail_test", "idx": i, "pad": pad }))
                .unwrap();
        }

        assert!(log.events_tail(0, 0).unwrap().is_empty());
        let last_5 = log.events_tail(0, 5).unwrap();
        assert_eq!(last_5.len(), 5);
        assert_eq!(last_5[0].seq, 135);
        assert_eq!(last_5[4].seq, 139);

        let filtered = log.events_tail(137, 10).unwrap();
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].seq, 137);
        assert_eq!(filtered[2].seq, 139);

        let all = log.events_tail(0, 500).unwrap();
        assert_eq!(all.len(), 140);
        assert_eq!(all[0].seq, 0);
        assert_eq!(all[139].seq, 139);

        drop(log);
        let _ = std::fs::remove_dir_all(&root);
    }
}
