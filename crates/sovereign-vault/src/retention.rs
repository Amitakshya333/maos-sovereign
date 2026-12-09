//! Retention enforcement: purge expired series/records/hourly rows, flip spent
//! manifests to `deleted`, and HMAC-audit the purge. Admin only. (`kb_facts`
//! rows are superseded, never deleted, and are untouched here.)
//!
//! Recoverability note: the audit ledger is a separate JSONL+HMAC store, not
//! SQLite, so vault deletes and the audit record cannot share one SQLite tx.
//! Instead retention emits `retention_purge_started` BEFORE the purge tx
//! (a broken ledger aborts before anything is touched), queues the
//! completion payload INSIDE the purge tx, and emits `retention_purge` after
//! commit. A failed completion write leaves the purge committed with the
//! record pending (never an error with a missing record); the next run
//! reconciles pending completions first, fail closed.

use crate::db::{
    delete_hourly_before_on, delete_records_before_on, delete_series_before_on,
    expire_manifests_on, insert_retention_completion_on,
};
use crate::AuditSink;
use sovereign_types::{Result, SovereignError};

/// One retention run outcome.
#[derive(Debug, Clone, Default)]
pub struct RetentionReport {
    pub deleted_series: u64,
    pub deleted_records: u64,
    pub deleted_hourly: u64,
    pub expired_manifests: u64,
    /// The purge committed but the completion audit write failed; the record
    /// is queued in SQLite and `reconcile_retention_completions` re-emits it.
    pub completion_pending: bool,
}

/// Purge with the wall clock (daemon/scheduler entry point).
pub fn apply_retention_now<A: AuditSink>(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source_id: Option<&str>,
) -> Result<RetentionReport> {
    apply_retention(db, caller, audit, source_id, chrono::Utc::now())
}

/// Purge rows older than each source's `retention_days` window for one source
/// (or all sources when `None`). `now` is injected for deterministic tests.
pub fn apply_retention<A: AuditSink>(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source_id: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<RetentionReport> {
    if !caller.is_admin() {
        return Err(SovereignError::PolicyDenied(
            "retention is admin-only".into(),
        ));
    }
    let sources = match source_id {
        Some(id) => vec![db
            .get_source(caller, id)?
            .ok_or_else(|| SovereignError::InvalidInput(format!("unknown source '{id}'")))?],
        None => db.list_sources(caller)?,
    };
    let mut cutoffs = serde_json::Map::new();
    for source in &sources {
        let cutoff = (now - chrono::Duration::days(source.retention_days))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        cutoffs.insert(source.source_id.clone(), serde_json::Value::String(cutoff));
    }
    if let Some(log) = audit {
        reconcile_retention_completions(db, caller, log)?;
    }
    if let Some(log) = audit {
        log.append_event(serde_json::json!({
            "kind": "retention_purge_started",
            "source_id": source_id.unwrap_or("all"),
            "cutoffs": cutoffs,
        }))
        .map_err(|e| SovereignError::Io(format!("audit ledger failed closed: {e}")))?;
    }
    let now_text = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let (mut report, purge_seq) = db.in_transaction(|tx| {
        let mut report = RetentionReport::default();
        for source in &sources {
            let cutoff = (now - chrono::Duration::days(source.retention_days))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            report.deleted_series += delete_series_before_on(tx, &source.source_id, &cutoff)?;
            report.deleted_records += delete_records_before_on(tx, &source.source_id, &cutoff)?;
            report.deleted_hourly += delete_hourly_before_on(tx, &source.source_id, &cutoff)?;
        }
        report.expired_manifests = expire_manifests_on(tx, &now_text, source_id)?;
        let purge_seq = if audit.is_some() {
            Some(insert_retention_completion_on(
                tx,
                &now_text,
                &completion_payload(&report, source_id, &cutoffs).to_string(),
            )?)
        } else {
            None
        };
        Ok((report, purge_seq))
    })?;
    if let (Some(log), Some(seq)) = (audit, purge_seq) {
        let mut event = completion_payload(&report, source_id, &cutoffs);
        event["purge_seq"] = serde_json::json!(seq);
        match log.append_event(event) {
            Ok(()) => db.mark_retention_completion_emitted(seq)?,
            // Committed purge, queued record: the next run reconciles it.
            Err(_) => report.completion_pending = true,
        }
    }
    Ok(report)
}

/// Completion event body shared by the live append and reconcile
/// (`purge_seq` is injected at emit time in both paths).
fn completion_payload(
    report: &RetentionReport,
    source_id: Option<&str>,
    cutoffs: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    serde_json::json!({
        "kind": "retention_purge",
        "source_id": source_id.unwrap_or("all"),
        "cutoffs": cutoffs,
        "deleted_series": report.deleted_series,
        "deleted_records": report.deleted_records,
        "deleted_hourly": report.deleted_hourly,
        "expired_manifests": report.expired_manifests,
    })
}

/// Emit queued retention completions left pending by failed completion-audit
/// writes (admin only, fail closed). Returns the emitted count. `purge_seq`
/// in each event dedupes a double emit after a crash between append and mark.
pub fn reconcile_retention_completions<A: AuditSink>(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    audit: &A,
) -> Result<u64> {
    if !caller.is_admin() {
        return Err(SovereignError::PolicyDenied(
            "retention reconcile is admin-only".into(),
        ));
    }
    let mut emitted = 0u64;
    for (seq, mut event) in db.pending_retention_completions()? {
        event["purge_seq"] = serde_json::json!(seq);
        audit
            .append_event(event)
            .map_err(|e| SovereignError::Io(format!("audit ledger failed: {e}")))?;
        db.mark_retention_completion_emitted(seq)?;
        emitted += 1;
    }
    Ok(emitted)
}
