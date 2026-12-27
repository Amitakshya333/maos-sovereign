use sovereign_agent::AgentAuditSink;
use sovereign_safety::{AuditLog, AuditVerifyReport, AuditVerifyStatus};
use sovereign_types::{AuditEvent, Result};
use std::path::Path;

pub type AuditVerifyResult = AuditVerifyReport;

/// Thin adapter delegating daemon and CLI audit operations to [`sovereign_safety::AuditLog`] (`C1`).
#[derive(Clone)]
pub struct AuditStore(AuditLog);

impl AuditStore {
    /// Open or create `audit.jsonl` + `audit.head` under `data_dir` with external HMAC key.
    pub fn open(data_dir: &Path) -> Result<Self> {
        AuditLog::open(data_dir).map(Self)
    }

    /// Shared single-writer ledger handle (AuditLog enforces an exclusive
    /// lock file, so a second `AuditLog::open` on the same dir must never be
    /// attempted; policy components clone this handle instead).
    pub fn log(&self) -> AuditLog {
        self.0.clone()
    }

    /// Path to external OS-protected HMAC key file.
    pub fn key_path(&self) -> &Path {
        self.0.key_path()
    }

    /// Path to external high-water anchor checkpoint paired with the HMAC key.
    pub fn anchor_path(&self) -> std::path::PathBuf {
        self.0.anchor_path()
    }

    /// Redact credentials, HMAC-chain, and persist `event` through the single-writer ledger.
    pub fn append(&self, event: serde_json::Value) -> Result<AuditEvent> {
        self.0.append(event)
    }

    /// Redact credentials, HMAC-chain, and persist a batch of events under one checkpoint.
    pub fn append_batch(&self, events: Vec<serde_json::Value>) -> Result<Vec<AuditEvent>> {
        self.0.append_batch(events)
    }

    /// Return recorded events with `seq >= since_seq`.
    pub fn events_since(&self, since_seq: u64) -> Result<Vec<AuditEvent>> {
        self.0.events_since(since_seq)
    }

    /// Return up to `limit` most recent events with `seq >= since_seq` in ascending order.
    pub fn events_tail(&self, since_seq: u64, limit: usize) -> Result<Vec<AuditEvent>> {
        self.0.events_tail(since_seq, limit)
    }

    /// Verify full chain integrity, external HMAC key, and companion `audit.head`.
    pub fn verify(&self) -> AuditVerifyResult {
        match self.0.verify() {
            Ok(report) => report,
            Err(err) => AuditVerifyResult {
                ok: false,
                status: AuditVerifyStatus::IoError,
                checked_events: 0,
                error: Some(err.to_string()),
            },
        }
    }

    /// Verify incrementally using the writer thread's verified watermark (`O(1)` when steady).
    pub fn verify_incremental(&self) -> AuditVerifyResult {
        match self.0.verify_incremental() {
            Ok(report) => report,
            Err(err) => AuditVerifyResult {
                ok: false,
                status: AuditVerifyStatus::IoError,
                checked_events: 0,
                error: Some(err.to_string()),
            },
        }
    }
}

impl AgentAuditSink for AuditStore {
    fn record_event(&self, payload: serde_json::Value) -> Result<u64> {
        Ok(self.append(payload)?.seq)
    }
}
