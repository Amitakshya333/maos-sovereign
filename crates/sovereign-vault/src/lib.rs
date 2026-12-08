#![forbid(unsafe_code)]

//! Company memory vault: identity, Caller filtering, raw store, facts, notes
//! (CW-04) plus connectors, profiler, rollups, and retention (CW-07).

pub mod access;
pub mod caller;
pub mod connectors;
pub mod db;
pub mod filter;
pub mod packs;
pub mod profile;
pub mod retention;
pub mod rollup;
pub mod tables;
pub mod users;

pub use access::{authorize_write, DocAccess};
pub use caller::{workstation_user_id, Caller, ClearanceLevel};
pub use connectors::{
    ingest_file, poll_drop_folder_once, scan_watched_folder_once, FileOutcome, PollReport,
};
pub use db::{
    FactQuery, FactRow, HourlyQuery, HourlyRow, ManifestRow, NewFact, NewManifest, NewNote,
    NewRecord, NewSeriesPoint, NewSource, NoteRow, RecordQuery, RecordRow, SeriesQuery, SeriesRow,
    SourceRow, VaultDb,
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
pub use retention::{apply_retention, RetentionReport};
pub use rollup::rebuild_hourly;
pub use tables::{
    media_type_for_path, normalize_ts, parse_csv_bytes, parse_json_table, parse_ndjson_table,
    parse_unit_from_header, read_table, read_xlsx_first_sheet, ts_format_tag, Cell, MediaType,
    Table,
};
pub use users::{NewUser, UserRecord, UserStore, RING_USERS_SCHEMA};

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
