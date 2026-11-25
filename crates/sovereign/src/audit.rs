use sovereign_agent::AgentAuditSink;
use sovereign_safety::{AuditLog, AuditVerifyReport};
use sovereign_types::{AuditEvent, Result};
use std::path::Path;

pub type AuditVerifyResult = AuditVerifyReport;

/// Thin adapter delegating daemon and CLI audit operations to [`sovereign_safety::AuditLog`] (`C1`).
#[derive(Clone)]
pub struct AuditStore(AuditLog);

impl AuditStore {
    /// Open or create `audit.jsonl` + `audit.head` under `data_dir`.
    pub fn open(data_dir: &Path) -> Result<Self> {
        AuditLog::open(data_dir).map(Self)
    }

    /// Redact credentials, hash-chain, and persist `event` through the single-writer ledger.
    pub fn append(&self, event: serde_json::Value) -> Result<AuditEvent> {
        self.0.append(event)
    }

    /// Return recorded events with `seq >= since_seq`.
    pub fn events_since(&self, since_seq: u64) -> Result<Vec<AuditEvent>> {
        self.0.events_since(since_seq)
    }

    /// Verify chain integrity and companion `audit.head` against tail truncation.
    pub fn verify(&self) -> AuditVerifyResult {
        match self.0.verify() {
            Ok(report) => report,
            Err(err) => AuditVerifyResult {
                ok: false,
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
