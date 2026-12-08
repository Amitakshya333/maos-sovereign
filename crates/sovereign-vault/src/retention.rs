//! Retention enforcement: purge expired series/records/hourly rows, flip spent
//! manifests to `deleted`, and HMAC-audit the purge. Admin only. (`kb_facts`
//! rows are superseded, never deleted, and are untouched here.)

use sovereign_safety::audit::AuditLog;
use sovereign_types::{Result, SovereignError};

/// One retention run outcome.
#[derive(Debug, Clone, Default)]
pub struct RetentionReport {
    pub deleted_series: u64,
    pub deleted_records: u64,
    pub deleted_hourly: u64,
    pub expired_manifests: u64,
}

/// Purge rows older than each source's `retention_days` window for one source
/// (or all sources when `None`). `now` is injected for deterministic tests.
pub fn apply_retention(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    audit: Option<&AuditLog>,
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
            .get_source(id)?
            .ok_or_else(|| SovereignError::InvalidInput(format!("unknown source '{id}'")))?],
        None => db.list_sources()?,
    };
    let mut report = RetentionReport::default();
    let mut cutoffs = serde_json::Map::new();
    for source in &sources {
        let cutoff = (now - chrono::Duration::days(source.retention_days))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        report.deleted_series += db.delete_series_before(&source.source_id, &cutoff)?;
        report.deleted_records += db.delete_records_before(&source.source_id, &cutoff)?;
        report.deleted_hourly += db.delete_hourly_before(&source.source_id, &cutoff)?;
        cutoffs.insert(source.source_id.clone(), serde_json::Value::String(cutoff));
    }
    let now_text = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    report.expired_manifests = db.expire_manifests(&now_text, source_id)?;
    if let Some(log) = audit {
        log.append(serde_json::json!({
            "kind": "retention_purge",
            "source_id": source_id.unwrap_or("all"),
            "cutoffs": cutoffs,
            "deleted_series": report.deleted_series,
            "deleted_records": report.deleted_records,
            "deleted_hourly": report.deleted_hourly,
            "expired_manifests": report.expired_manifests,
        }))
        .map_err(|e| SovereignError::Io(format!("audit ledger failed: {e}")))?;
    }
    Ok(report)
}
