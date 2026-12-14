#![forbid(unsafe_code)]

//! Company memory vault: identity, Caller filtering, raw store, facts, notes
//! (CW-04) plus connectors, profiler, rollups, and retention (CW-07).

pub mod access;
pub mod baselines;
pub mod caller;
pub mod connectors;
pub mod db;
pub mod digest;
pub mod discovery;
pub mod filter;
pub mod packs;
pub mod profile;
pub mod retention;
pub mod rollup;
pub mod tables;
pub mod users;
pub mod viewer;

pub use access::{authorize_write, DocAccess};
pub use baselines::{detect_anomalies, Anomaly, AnomalyKind, BaselineQuery};
pub use caller::{workstation_user_id, Caller, ClearanceLevel};
pub use connectors::{
    ingest_file, poll_drop_dir_as, poll_drop_folder_once, scan_watched_dir_as,
    scan_watched_folder_once, FileOutcome, PollReport,
};
pub use db::{
    DigestRunRow, FactQuery, FactRow, HourlyQuery, HourlyRow, LinkRow, ManifestRow, NewFact,
    NewManifest, NewNote, NewRecord, NewSeriesPoint, NewSource, NoteHit, NoteRow, RecordQuery,
    RecordRow, ResolvedWikilink, SeriesQuery, SeriesRow, SourceRow, VaultDb,
};
pub use digest::{
    build_brief, check_numerals, fmt_num, local_today_ymd, past_local_hhmm, run_digest,
    upsert_fact, validate_digest_scope, Brief, BriefBullet, BriefSection, DigestNarrator,
    DigestReport,
};
pub use discovery::{
    draft_prompt, load_domain, parse_draft_response, profile_source, save_domain, utc_now_stamp,
    validate_domain, DomainEntity, DomainEvent, DomainMetric, DomainModel, SuggestedCoworker,
    SuggestedRoutine,
};
pub use filter::{build_caller_filter, CallerFilter};
pub use packs::{
    allowed_labels_for, builtin_packs, detect_labels, load_label_packs, min_level_for_labels,
    normalize_label, LabelPack, PackDetector,
};
pub use profile::{
    classify_table, extract_md_headings, profile_files, schema_hash_for, DocEntry, EntityColumn,
    EventColumn, NumericColumn, SourceProfile, TableLayout, TsColumn, PROFILE_SCHEMA_VERSION,
};
pub use retention::{
    apply_retention, apply_retention_now, reconcile_retention_completions, RetentionReport,
};
pub use rollup::rebuild_hourly;
pub use tables::{
    media_type_for_path, normalize_ts, parse_csv_bytes, parse_json_table, parse_ndjson_table,
    parse_unit_from_header, read_table, read_xlsx_first_sheet, ts_format_tag, Cell, MediaType,
    Table,
};
pub use users::{NewUser, UserRecord, UserStore, RING_USERS_SCHEMA};
pub use viewer::{
    list_daily_notes_as, list_digest_runs, list_links_as, list_note_index_as, list_note_tags_as,
    note_backlinks_as, note_links_as, search_notes_as,
};

/// Sink for connector/retention audit events. Tests pass `&AuditLog` directly;
/// the daemon passes a closure over its `AuditStore` (no second ledger handle).
pub trait AuditSink {
    fn append_event(&self, event: serde_json::Value) -> sovereign_types::Result<()>;
}

impl AuditSink for sovereign_safety::audit::AuditLog {
    fn append_event(&self, event: serde_json::Value) -> sovereign_types::Result<()> {
        self.append(event).map(|_| ())
    }
}

impl<F> AuditSink for F
where
    F: Fn(serde_json::Value) -> sovereign_types::Result<()>,
{
    fn append_event(&self, event: serde_json::Value) -> sovereign_types::Result<()> {
        self(event)
    }
}

/// Crate version marker for workspace smoke and offline build verification.
pub fn vault_crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::vault_crate_version;

    #[test]
    fn vault_crate_exposes_version() {
        assert_eq!(vault_crate_version(), env!("CARGO_PKG_VERSION"));
    }
}
