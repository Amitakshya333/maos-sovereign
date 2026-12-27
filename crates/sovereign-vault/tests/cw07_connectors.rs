//! CW-07 connectors: drop-folder polling, watched-folder scans, idempotent raw
//! ingest, hourly rollups, retention, and HMAC audit entries.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    apply_retention, poll_drop_folder_once, rebuild_hourly, reconcile_retention_completions,
    scan_watched_folder_once, Caller, DocAccess, HourlyQuery, NewSeriesPoint, NewSource,
    RecordQuery, SeriesQuery, VaultDb,
};
use support::*;

fn all_series() -> SeriesQuery {
    SeriesQuery {
        entity: None,
        metric: None,
        scope: None,
        from_ts: None,
        to_ts: None,
        limit: 100_000,
    }
}

fn all_records() -> RecordQuery {
    RecordQuery {
        scope: None,
        from_ts: None,
        to_ts: None,
        limit: 100_000,
    }
}

#[test]
fn drop_folder_poll_moves_files_to_done_and_ingests() {
    let root = fresh_dir("drop_poll");
    let drop = root.join("drop");
    copy_fixture_set("manufacturing", &drop);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();

    let report = poll_drop_folder_once(
        &db,
        &caller,
        Some(&audit),
        &drop_source("src_mfg", &drop, "manufacturing"),
        &drop,
    )
    .unwrap();
    assert_eq!(report.scanned, 4);
    assert_eq!(report.ingested, 4);
    assert_eq!(report.moved, 4);
    assert_eq!(report.failed, 0);
    assert!(report.errors.is_empty());

    // Drop dir holds only done/ now; every file moved.
    let remaining: Vec<_> = std::fs::read_dir(&drop)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(remaining, vec![std::ffi::OsString::from("done")]);
    let done_count = std::fs::read_dir(drop.join("done")).unwrap().count();
    assert_eq!(done_count, 4);

    // 480 telemetry rows x 3 numerics + 4 event rows x 1 numeric - 4 cross-file
    // dupes (same values) = 1440 series points; 484 record rows; 4 manifests.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 484);
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 4);

    // Started + ingested HMAC audit pair per file; chain verifies.
    assert_eq!(
        audit_kinds(&audit),
        vec![
            "source_file_ingest_started",
            "source_file_ingested",
            "source_file_ingest_started",
            "source_file_ingested",
            "source_file_ingest_started",
            "source_file_ingested",
            "source_file_ingest_started",
            "source_file_ingested",
        ]
    );
    let verify = audit.verify().unwrap();
    assert!(verify.ok);
    assert_eq!(verify.checked_events, 8);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn drop_poll_is_idempotent_on_reingest() {
    let root = fresh_dir("drop_idem");
    let drop = root.join("drop");
    copy_fixture_set("manufacturing", &drop);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = drop_source("src_mfg", &drop, "manufacturing");

    let first = poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(first.ingested, 4);

    // Move files back and poll again: nothing new lands.
    for entry in std::fs::read_dir(drop.join("done")).unwrap() {
        let entry = entry.unwrap();
        std::fs::rename(entry.path(), drop.join(entry.file_name())).unwrap();
    }
    let second = poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(second.scanned, 4);
    assert_eq!(second.ingested, 0);
    assert_eq!(second.skipped_unchanged, 4);
    assert_eq!(second.moved, 4);

    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 484);
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 4);
    // Only the first poll is audited: 4 started + ingested pairs.
    assert_eq!(audit.events_since(0).unwrap().len(), 8);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn all_three_sets_ingest_with_expected_counts() {
    let root = fresh_dir("three_sets");
    let (db, audit) = open_db_audit(&root);
    let caller = admin();

    for (set, src_id) in [
        ("manufacturing", "src_mfg"),
        ("cold_chain", "src_cc"),
        ("retail", "src_ret"),
    ] {
        let dir = root.join(set);
        copy_fixture_set(set, &dir);
        let report = scan_watched_folder_once(
            &db,
            &caller,
            Some(&audit),
            &watched_source(src_id, &dir, set),
        )
        .unwrap();
        assert_eq!(report.failed, 0, "{set}: {:?}", report.errors);
    }

    // manufacturing: 480x3 + 4x1 - 4 dupes; cold_chain: 716x3 + 39x1 (distinct
    // entity keys, no dupes); retail: 90x3 + 270x2 + 4x3.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_series(&caller, "src_cc").unwrap(), 2187);
    assert_eq!(db.count_series(&caller, "src_ret").unwrap(), 822);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 484);
    assert_eq!(db.count_records(&caller, "src_cc").unwrap(), 755);
    assert_eq!(db.count_records(&caller, "src_ret").unwrap(), 364);
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 4);
    assert_eq!(db.count_manifest(&caller, "src_cc", None).unwrap(), 5);
    assert_eq!(db.count_manifest(&caller, "src_ret", None).unwrap(), 5);

    // Spot-check anomaly values landed verbatim in series + records.
    let spike = db
        .query_series_as(
            &caller,
            &SeriesQuery {
                entity: Some("M-102".into()),
                metric: Some("head_temp_c".into()),
                from_ts: Some("2026-11-15T12:00:00Z".into()),
                to_ts: Some("2026-11-15T12:00:00Z".into()),
                ..all_series()
            },
        )
        .unwrap();
    assert_eq!(spike.len(), 1);
    assert_eq!(spike[0].val, 148.5);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn watched_folder_scan_is_readonly_recursive_and_idempotent() {
    let root = fresh_dir("watched");
    let share = root.join("share");
    let nested = share.join("sub").join("deep");
    copy_fixture_set("manufacturing", &nested);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = watched_source("src_w", &share, "ops");

    let first = scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();
    assert_eq!(first.ingested, 4);
    assert_eq!(first.moved, 0);

    // Read-only: source tree untouched (4 files still nested, no done/ created).
    assert_eq!(
        std::fs::read_dir(&nested).unwrap().count(),
        4,
        "watched files must stay in place"
    );
    assert!(!share.join("done").exists());

    let second = scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();
    assert_eq!(second.ingested, 0);
    assert_eq!(second.skipped_unchanged, 4);
    assert_eq!(db.count_series(&caller, "src_w").unwrap(), 1440);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn changed_file_supersedes_manifest_and_adds_only_new_points() {
    let root = fresh_dir("supersede");
    let drop = root.join("drop");
    copy_fixture_set("manufacturing", &drop);
    // Trim to one tabular file for a tight delta.
    std::fs::remove_file(drop.join("events.ndjson")).unwrap();
    std::fs::remove_file(drop.join("sop_manufacturing.md")).unwrap();
    std::fs::remove_file(drop.join("restricted_formula_spec.md")).unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = drop_source("src_mfg", &drop, "manufacturing");

    poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);

    // Append one row (new timestamp) and re-ingest from done/.
    let done_csv = drop.join("done").join("telemetry_30d.csv");
    let mut csv = std::fs::read_to_string(&done_csv).unwrap();
    csv.push_str("2026-12-07T19:00:00Z,M-101,18.2,81.0,0,running\n");
    std::fs::write(&done_csv, &csv).unwrap();
    std::fs::rename(&done_csv, drop.join("telemetry_30d.csv")).unwrap();

    let report = poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(report.ingested, 1);
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1443);

    let manifests = db.list_manifest_as(&caller, Some("src_mfg"), None).unwrap();
    assert_eq!(manifests.len(), 2);
    assert_eq!(
        db.count_manifest(&caller, "src_mfg", Some("active"))
            .unwrap(),
        1
    );
    assert_eq!(
        db.count_manifest(&caller, "src_mfg", Some("superseded"))
            .unwrap(),
        1
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unsupported_files_stay_and_are_skipped() {
    let root = fresh_dir("unsupported");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    std::fs::write(drop.join("stray.dat"), b"\x00\x01binary").unwrap();
    std::fs::write(drop.join("notes.md"), "# Title\n\nBody.\n").unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();

    let report = poll_drop_folder_once(
        &db,
        &caller,
        Some(&audit),
        &drop_source("src_mfg", &drop, "manufacturing"),
        &drop,
    )
    .unwrap();
    assert_eq!(report.scanned, 2);
    assert_eq!(report.ingested, 1);
    assert_eq!(report.skipped_unsupported, 1);
    assert_eq!(report.moved, 1);

    // Unsupported file is left in place (never silently dropped).
    assert!(drop.join("stray.dat").exists());
    assert!(drop.join("done").join("notes.md").exists());
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hourly_rollup_values_are_correct_and_idempotent() {
    let root = fresh_dir("rollup");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();

    let written = rebuild_hourly(&db, &caller, Some("src_mfg")).unwrap();
    // 4 entities x 3 metrics x 120 distinct hours, one point per bucket.
    assert_eq!(written, 1440);
    assert_eq!(db.count_hourly(&caller, "src_mfg").unwrap(), 1440);

    let buckets = db
        .query_hourly_as(
            &caller,
            &HourlyQuery {
                entity: Some("M-102".into()),
                metric: Some("head_temp_c".into()),
                scope: None,
                from_hour: Some("2026-11-15T12:00:00Z".into()),
                to_hour: Some("2026-11-15T12:00:00Z".into()),
                limit: 10,
            },
        )
        .unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].min, 148.5);
    assert_eq!(buckets[0].max, 148.5);
    assert_eq!(buckets[0].avg, 148.5);
    assert_eq!(buckets[0].n, 1);
    assert_eq!(buckets[0].unit, "c");
    assert_eq!(buckets[0].scope, "manufacturing");

    // Rebuild is idempotent.
    let rewritten = rebuild_hourly(&db, &caller, Some("src_mfg")).unwrap();
    assert_eq!(rewritten, 1440);
    assert_eq!(db.count_hourly(&caller, "src_mfg").unwrap(), 1440);

    // Non-admin callers cannot rebuild rollups.
    let outsider = Caller::new(
        "usr_out",
        vec!["ops".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(rebuild_hourly(&db, &outsider, Some("src_mfg")).is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn retention_purges_old_rows_flips_manifests_and_audits() {
    let root = fresh_dir("retention");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    rebuild_hourly(&db, &caller, Some("src_mfg")).unwrap();

    // Far-future now: everything (Nov-Dec 2026) is past the 90-day window.
    let now = chrono::DateTime::parse_from_rfc3339("2028-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let report = apply_retention(&db, &caller, Some(&audit), Some("src_mfg"), now).unwrap();
    assert_eq!(report.deleted_series, 1440);
    assert_eq!(report.deleted_records, 484);
    assert_eq!(report.deleted_hourly, 1440);
    assert_eq!(report.expired_manifests, 4);

    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 0);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 0);
    assert_eq!(db.count_hourly(&caller, "src_mfg").unwrap(), 0);
    assert_eq!(
        db.count_manifest(&caller, "src_mfg", Some("deleted"))
            .unwrap(),
        4
    );

    let kinds = audit_kinds(&audit);
    assert!(kinds.iter().any(|k| k == "retention_purge"));
    // F5: started precedes the completion record.
    let started_pos = kinds
        .iter()
        .position(|k| k == "retention_purge_started")
        .unwrap();
    let purge_pos = kinds.iter().position(|k| k == "retention_purge").unwrap();
    assert!(started_pos < purge_pos);
    let purge = audit
        .events_since(0)
        .unwrap()
        .into_iter()
        .find(|e| e.event.get("kind").and_then(|v| v.as_str()) == Some("retention_purge"))
        .unwrap();
    assert_eq!(
        purge.event.get("deleted_series").and_then(|v| v.as_u64()),
        Some(1440)
    );
    assert!(audit.verify().unwrap().ok);

    // Non-admin callers cannot run retention.
    let outsider = Caller::new(
        "usr_out",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(apply_retention(&db, &outsider, Some(&audit), Some("src_mfg"), now).is_err());

    // Fresh window purges nothing.
    let root2 = fresh_dir("retention_fresh");
    let dir2 = root2.join("mfg");
    copy_fixture_set("manufacturing", &dir2);
    let (db2, audit2) = open_db_audit(&root2);
    scan_watched_folder_once(
        &db2,
        &caller,
        Some(&audit2),
        &watched_source("src_mfg", &dir2, "manufacturing"),
    )
    .unwrap();
    let fresh_now = chrono::DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let fresh = apply_retention(&db2, &caller, Some(&audit2), Some("src_mfg"), fresh_now).unwrap();
    assert_eq!(fresh.deleted_series, 0);
    assert_eq!(fresh.deleted_records, 0);
    assert_eq!(fresh.expired_manifests, 0);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

/// F5: a broken audit ledger aborts retention before anything is purged.
#[test]
fn retention_audit_failure_aborts_purge() {
    let root = fresh_dir("retention_fail_closed");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    std::fs::remove_file(audit.key_path()).unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2028-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert!(apply_retention(&db, &caller, Some(&audit), Some("src_mfg"), now).is_err());
    // Nothing purged, nothing flipped.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 484);
    assert_eq!(
        db.count_manifest(&caller, "src_mfg", Some("active"))
            .unwrap(),
        4
    );
    assert_eq!(
        db.count_manifest(&caller, "src_mfg", Some("deleted"))
            .unwrap(),
        0
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn source_registration_requires_admin() {
    let root = fresh_dir("src_admin");
    let (db, _audit) = open_db_audit(&root);
    let outsider = Caller::new(
        "usr_out",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    let spec = watched_source("src_x", &root, "manufacturing");
    let denied = db.insert_source(&outsider, &spec);
    assert!(denied.is_err());
    db.insert_source(&admin(), &spec).unwrap();
    assert!(db.get_source(&admin(), "src_x").unwrap().is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_row_carries_scope_and_labels() {
    let root = fresh_dir("scope_labels");
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    for (set, src_id) in [
        ("manufacturing", "src_mfg"),
        ("cold_chain", "src_cc"),
        ("retail", "src_ret"),
    ] {
        let dir = root.join(set);
        copy_fixture_set(set, &dir);
        scan_watched_folder_once(
            &db,
            &caller,
            Some(&audit),
            &watched_source(src_id, &dir, set),
        )
        .unwrap();
    }
    rebuild_hourly(&db, &caller, None).unwrap();
    assert_eq!(db.count_rows_missing_scope_or_labels(&caller).unwrap(), 0);
    // Sanity: the probe ran over a non-empty store.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn outsider_record_query_is_wired_for_acl() {
    // Smoke: record reads resolve through the Caller filter (full matrix in cw07_acl).
    let root = fresh_dir("records_smoke");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    let rows = db.query_records_as(&caller, &all_records()).unwrap();
    assert_eq!(rows.len(), 484);
    assert!(rows.iter().all(|r| r.scope == "manufacturing"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn broken_audit_ledger_fails_ingest_closed() {
    let root = fresh_dir("audit_closed");
    let drop = root.join("drop");
    copy_fixture_set("manufacturing", &drop);
    let (db, audit) = open_db_audit(&root);
    // Remove the external HMAC key: every append now fails.
    std::fs::remove_file(audit.key_path()).unwrap();
    let caller = admin();
    let report = poll_drop_folder_once(
        &db,
        &caller,
        Some(&audit),
        &drop_source("src_mfg", &drop, "manufacturing"),
        &drop,
    )
    .unwrap();
    assert_eq!(report.ingested, 0);
    assert_eq!(report.failed, 4);
    assert!(report.errors.iter().all(|e| e.contains("audit")));
    // Nothing landed, nothing moved.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 0);
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 0);
    assert_eq!(std::fs::read_dir(&drop).unwrap().count(), 4);
    assert!(!drop.join("done").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn source_profile_stores_and_roundtrips() {
    use sovereign_vault::profile_files;
    let root = fresh_dir("profile_store");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, _audit) = open_db_audit(&root);
    let caller = admin();
    db.insert_source(&caller, &drop_source("src_mfg", &dir, "manufacturing"))
        .unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let profile = profile_files("src_mfg", "manufacturing", &files).unwrap();
    let json = serde_json::to_string(&profile).unwrap();
    let id = db
        .store_profile(&caller, "src_mfg", &json, &profile.schema_hash)
        .unwrap();
    assert!(id.starts_with("prf_"));
    let stored = db
        .get_latest_profile(&caller, "src_mfg")
        .unwrap()
        .expect("profile");
    assert_eq!(stored.0, id);
    assert_eq!(stored.1, profile.schema_hash);
    assert_eq!(stored.2, json);
    assert_eq!(
        db.get_source(&caller, "src_mfg")
            .unwrap()
            .unwrap()
            .schema_hash,
        profile.schema_hash
    );
    // Re-store is idempotent (same deterministic id).
    let id2 = db
        .store_profile(&caller, "src_mfg", &json, &profile.schema_hash)
        .unwrap();
    assert_eq!(id, id2);
    // Non-admin cannot store.
    let outsider = Caller::new(
        "usr_out",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(db
        .store_profile(&outsider, "src_mfg", &json, &profile.schema_hash)
        .is_err());
    let _ = std::fs::remove_dir_all(&root);
}

fn all_hourly() -> HourlyQuery {
    HourlyQuery {
        entity: None,
        metric: None,
        scope: None,
        from_hour: None,
        to_hour: None,
        limit: 100_000,
    }
}

/// F1: a mid-ingest failure rolls back the manifest row and keeps the file out
/// of `done/` (one SQLite tx around manifest + rows).
#[test]
fn ingest_failure_rolls_back_manifest_and_keeps_file_out_of_done() {
    let root = fresh_dir("tx_rollback");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    // Invalid UTF-8 CSV: manifest upsert would succeed, table parse fails.
    std::fs::write(
        drop.join("broken.csv"),
        b"timestamp,entity_id\n\xff\xfe\x00bad",
    )
    .unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let report = poll_drop_folder_once(
        &db,
        &caller,
        Some(&audit),
        &drop_source("src_tx", &drop, "ops"),
        &drop,
    )
    .unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(report.moved, 0);
    assert_eq!(db.count_manifest(&caller, "src_tx", None).unwrap(), 0);
    assert!(drop.join("broken.csv").exists());
    assert!(!drop.join("done").join("broken.csv").exists());
    // Audit shows the attempt and the failure, never a phantom ingest.
    assert_eq!(
        audit_kinds(&audit),
        vec!["source_file_ingest_started", "source_file_ingest_failed"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A watched folder is polled every 30 seconds: only real changes reach the ledger.
#[test]
fn unchanged_watched_files_are_not_audited() {
    let root = fresh_dir("quiet_scan");
    let folder = root.join("watched");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("note.md");
    std::fs::write(&file, "first").unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = watched_source("src_quiet", &folder, "ops");
    let scan = || scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();
    let pair = ["source_file_ingest_started", "source_file_ingested"];

    assert_eq!(scan().ingested, 1);
    for _ in 0..3 {
        assert_eq!(scan().skipped_unchanged, 1);
    }
    assert_eq!(audit_kinds(&audit), pair);

    std::fs::write(&file, "second").unwrap();
    assert_eq!(scan().ingested, 1);
    assert_eq!(audit_kinds(&audit), [pair, pair].concat());
    assert!(audit.verify().unwrap().ok);
    let _ = std::fs::remove_dir_all(&root);
}

/// F2: reverting a file to an older content hash re-activates that hash.
#[test]
fn reverted_file_reactivates_older_content_hash() {
    let root = fresh_dir("revert");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    let v1 = "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,10.0\n2026-03-01T01:00:00Z,E-01,11.0\n";
    let v2 = "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,20.0\n2026-03-01T01:00:00Z,E-01,21.0\n";
    let file = drop.join("data.csv");
    std::fs::write(&file, v1).unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = drop_source("src_rev", &drop, "ops");
    poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    let first_active = db
        .list_manifest_as(&caller, Some("src_rev"), Some("active"))
        .unwrap();
    assert_eq!(first_active.len(), 1);
    let v1_sha = first_active[0].sha256.clone();

    // v2 supersedes v1; queries show v2 values.
    std::fs::rename(drop.join("done").join("data.csv"), &file).unwrap();
    std::fs::write(&file, v2).unwrap();
    poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(
        db.count_manifest(&caller, "src_rev", Some("active"))
            .unwrap(),
        1
    );
    assert_eq!(
        db.count_manifest(&caller, "src_rev", Some("superseded"))
            .unwrap(),
        1
    );
    let point_query = SeriesQuery {
        entity: Some("E-01".into()),
        metric: Some("reading".into()),
        from_ts: Some("2026-03-01T00:00:00Z".into()),
        to_ts: Some("2026-03-01T00:00:00Z".into()),
        ..all_series()
    };
    assert_eq!(
        db.query_series_as(&caller, &point_query).unwrap()[0].val,
        20.0
    );

    // Revert to v1 bytes: the older hash re-activates, v1 values return.
    std::fs::rename(drop.join("done").join("data.csv"), &file).unwrap();
    std::fs::write(&file, v1).unwrap();
    let report = poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(report.ingested, 1);
    assert_eq!(
        db.count_manifest(&caller, "src_rev", Some("active"))
            .unwrap(),
        1
    );
    assert_eq!(
        db.count_manifest(&caller, "src_rev", Some("superseded"))
            .unwrap(),
        1
    );
    let active = db
        .list_manifest_as(&caller, Some("src_rev"), Some("active"))
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].sha256, v1_sha);
    assert_eq!(
        db.query_series_as(&caller, &point_query).unwrap()[0].val,
        10.0
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// F3: a revised value at an existing ts overwrites the point (never IGNORE)
/// and the affected hourly bucket is recomputed inside the ingest tx.
#[test]
fn revised_value_at_existing_ts_updates_point_and_bucket() {
    let root = fresh_dir("revise");
    let dir = root.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("data.csv");
    std::fs::write(
        &file,
        "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,10.0\n2026-03-01T01:00:00Z,E-01,11.0\n",
    )
    .unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = watched_source("src_rev3", &dir, "ops");
    scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();
    rebuild_hourly(&db, &caller, Some("src_rev3")).unwrap();
    assert_eq!(db.count_series(&caller, "src_rev3").unwrap(), 2);

    std::fs::write(
        &file,
        "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,99.0\n2026-03-01T01:00:00Z,E-01,11.0\n",
    )
    .unwrap();
    scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();

    // Still 2 points (update, not insert); revised value visible, bucket fresh.
    assert_eq!(db.count_series(&caller, "src_rev3").unwrap(), 2);
    let point_query = SeriesQuery {
        entity: Some("E-01".into()),
        metric: Some("reading".into()),
        from_ts: Some("2026-03-01T00:00:00Z".into()),
        to_ts: Some("2026-03-01T00:00:00Z".into()),
        ..all_series()
    };
    assert_eq!(
        db.query_series_as(&caller, &point_query).unwrap()[0].val,
        99.0
    );
    let buckets = db
        .query_hourly_as(
            &caller,
            &HourlyQuery {
                entity: Some("E-01".into()),
                metric: Some("reading".into()),
                from_hour: Some("2026-03-01T00:00:00Z".into()),
                to_hour: Some("2026-03-01T00:00:00Z".into()),
                ..all_hourly()
            },
        )
        .unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].avg, 99.0);
    assert_eq!(buckets[0].n, 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// F4: series/records link to their manifest; superseded/deleted manifests'
/// rows are hidden from queries while legacy direct writes stay visible.
#[test]
fn superseded_manifest_rows_are_hidden_from_queries() {
    let root = fresh_dir("manifest_link");
    let dir = root.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("data.csv");
    std::fs::write(
        &file,
        "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,10.0\n2026-03-01T00:00:00Z,E-02,12.0\n",
    )
    .unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let source = watched_source("src_link", &dir, "ops");
    scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();
    assert_eq!(db.count_series(&caller, "src_link").unwrap(), 2);

    // v2 drops E-02 and revises E-01.
    std::fs::write(
        &file,
        "timestamp,entity_id,reading\n2026-03-01T00:00:00Z,E-01,50.0\n",
    )
    .unwrap();
    scan_watched_folder_once(&db, &caller, Some(&audit), &source).unwrap();

    let gone = db
        .query_series_as(
            &caller,
            &SeriesQuery {
                entity: Some("E-02".into()),
                ..all_series()
            },
        )
        .unwrap();
    assert!(gone.is_empty(), "superseded rows must be hidden");
    let kept = db
        .query_series_as(
            &caller,
            &SeriesQuery {
                entity: Some("E-01".into()),
                ..all_series()
            },
        )
        .unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].val, 50.0);
    assert_eq!(db.count_series(&caller, "src_link").unwrap(), 1);
    assert_eq!(db.count_records(&caller, "src_link").unwrap(), 1);

    // Legacy direct writes (no manifest) stay visible.
    db.insert_series_point(
        &caller,
        &NewSeriesPoint {
            entity: "E-09".into(),
            metric: "reading".into(),
            ts: "2026-03-01T00:00:00Z".into(),
            val: 7.0,
            unit: "".into(),
            quality: "good".into(),
            source_id: "src_link".into(),
            doc_id: String::new(),
        },
        &DocAccess::new("ops", vec![], "internal").unwrap(),
    )
    .unwrap();
    assert_eq!(db.count_series(&caller, "src_link").unwrap(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

/// F8: re-registering a source updates config in place; data, created_at,
/// poll stamp, and schema hash survive (no OR REPLACE cascade).
#[test]
fn reregistering_source_preserves_data_and_created_at() {
    let root = fresh_dir("reregister");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    rebuild_hourly(&db, &caller, Some("src_mfg")).unwrap();
    let before = db.get_source(&caller, "src_mfg").unwrap().expect("source");

    // Same access triple (relabeling with rows present is rejected); the
    // config columns still update in place.
    let updated = NewSource {
        source_id: "src_mfg".into(),
        kind: "watched_folder".into(),
        location: dir.join("moved").to_string_lossy().into_owned(),
        scope: "manufacturing".into(),
        labels: Vec::new(),
        clearance: "internal".into(),
        retention_days: 30,
    };
    db.insert_source(&caller, &updated).unwrap();

    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_records(&caller, "src_mfg").unwrap(), 484);
    assert_eq!(db.count_hourly(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_manifest(&caller, "src_mfg", None).unwrap(), 4);
    let after = db.get_source(&caller, "src_mfg").unwrap().expect("source");
    assert_eq!(after.retention_days, 30);
    assert!(after.labels.is_empty());
    assert_eq!(after.created_at, before.created_at);
    assert_eq!(after.last_polled_at, before.last_polled_at);
    assert_eq!(after.schema_hash, before.schema_hash);
    let _ = std::fs::remove_dir_all(&root);
}

/// R2-F1: a failed completion audit never loses the purge record: the purge
/// commits, the completion stays pending, and reconcile emits it exactly once.
#[test]
fn retention_completion_audit_failure_recovers_pending_record() {
    let root = fresh_dir("retention_completion_recover");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    rebuild_hourly(&db, &caller, Some("src_mfg")).unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2028-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    // Ledger accepts `started` but fails the completion write.
    let fail_completion = |event: serde_json::Value| -> sovereign_types::Result<()> {
        if event.get("kind").and_then(|v| v.as_str()) == Some("retention_purge") {
            return Err(sovereign_types::SovereignError::Io(
                "completion ledger down".into(),
            ));
        }
        Ok(())
    };
    // Committed purge + pending completion, NOT an error with a missing record.
    let report =
        apply_retention(&db, &caller, Some(&fail_completion), Some("src_mfg"), now).unwrap();
    assert!(report.completion_pending);
    assert_eq!(report.deleted_series, 1440);
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 0);
    // Recover with the real ledger: exactly one completion, with run-1 counts.
    assert_eq!(
        reconcile_retention_completions(&db, &caller, &audit).unwrap(),
        1
    );
    let completions: Vec<_> = audit
        .events_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.event.get("kind").and_then(|v| v.as_str()) == Some("retention_purge"))
        .collect();
    assert_eq!(completions.len(), 1);
    assert_eq!(
        completions[0]
            .event
            .get("deleted_series")
            .and_then(|v| v.as_u64()),
        Some(1440)
    );
    assert!(completions[0]
        .event
        .get("purge_seq")
        .and_then(|v| v.as_i64())
        .is_some());
    // Reconcile is idempotent.
    assert_eq!(
        reconcile_retention_completions(&db, &caller, &audit).unwrap(),
        0
    );
    assert!(audit.verify().unwrap().ok);
    let _ = std::fs::remove_dir_all(&root);
}

/// R2-F2: reactivating a previously expired hash refreshes `retention_until`
/// so the next expiry pass does not immediately purge it again.
#[test]
fn reactivated_manifest_gets_fresh_retention_window() {
    let root = fresh_dir("reactivate_retention");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let mut source = drop_source("src_rret", &drop, "manufacturing");
    source.retention_days = 30;
    let file = drop.join("data.csv");
    let v1 = "timestamp,entity_id,reading\n2026-03-01T00:00:05Z,E-01,10.0\n";
    let v2 = "timestamp,entity_id,reading\n2026-03-01T00:00:05Z,E-01,20.0\n";
    std::fs::write(&file, v1).unwrap();
    poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    let until_v1 = db
        .list_manifest_as(&caller, Some("src_rret"), Some("active"))
        .unwrap()
        .pop()
        .expect("active v1")
        .retention_until
        .expect("retention_until");
    // Expire v1 while active, then ingest v2.
    let far = chrono::DateTime::parse_from_rfc3339("2028-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    apply_retention(&db, &caller, Some(&audit), Some("src_rret"), far).unwrap();
    assert_eq!(
        db.count_manifest(&caller, "src_rret", Some("deleted"))
            .unwrap(),
        1
    );
    std::fs::rename(drop.join("done").join("data.csv"), &file).unwrap();
    std::fs::write(&file, v2).unwrap();
    poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    // Widen the window, then revert to v1 bytes: deleted v1 re-activates.
    source.retention_days = 120;
    db.insert_source(&caller, &source).unwrap();
    std::fs::rename(drop.join("done").join("data.csv"), &file).unwrap();
    std::fs::write(&file, v1).unwrap();
    let repoll = poll_drop_folder_once(&db, &caller, Some(&audit), &source, &drop).unwrap();
    assert_eq!(repoll.ingested, 1);
    let active = db
        .list_manifest_as(&caller, Some("src_rret"), Some("active"))
        .unwrap();
    assert_eq!(active.len(), 1);
    let until_v2 = active[0].retention_until.clone().expect("retention_until");
    let parse = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    };
    assert!(
        (parse(&until_v2) - parse(&until_v1)) > chrono::Duration::days(89),
        "reactivation must refresh retention_until ({until_v1} -> {until_v2})"
    );
    // An expiry pass inside the fresh window keeps the reactivated row
    // (the stale window would already have expired).
    let soon = chrono::Utc::now() + chrono::Duration::days(45);
    apply_retention(&db, &caller, Some(&audit), Some("src_rret"), soon).unwrap();
    assert_eq!(
        db.count_manifest(&caller, "src_rret", Some("active"))
            .unwrap(),
        1
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// R2-F3: scope/label/clearance mutation is rejected while a source has rows
/// (mixed-label hourly buckets would leak across label sets); empty sources
/// may be relabeled and non-access config still updates.
#[test]
fn source_access_labels_immutable_while_rows_exist() {
    let root = fresh_dir("source_labels_locked");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_mfg", &dir, "manufacturing"),
    )
    .unwrap();
    // Label mutation rejected; data and labels intact.
    let mut relabeled = watched_source("src_mfg", &dir, "manufacturing");
    relabeled.labels = vec!["relabeled".into()];
    let err = db.insert_source(&caller, &relabeled).unwrap_err();
    assert!(
        matches!(err, sovereign_types::SovereignError::PolicyDenied(_)),
        "want PolicyDenied, got {err:?}"
    );
    // Scope and clearance mutation rejected too.
    let rescoped = watched_source("src_mfg", &dir, "other_scope");
    assert!(db.insert_source(&caller, &rescoped).is_err());
    let mut recleared = watched_source("src_mfg", &dir, "manufacturing");
    recleared.clearance = "restricted".into();
    assert!(db.insert_source(&caller, &recleared).is_err());
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    let row = db.get_source(&caller, "src_mfg").unwrap().expect("source");
    assert!(row.labels.is_empty());
    // Empty sources may still be relabeled (nothing to leak).
    db.insert_source(&caller, &watched_source("src_empty", &dir, "manufacturing"))
        .unwrap();
    let mut fresh = watched_source("src_empty", &dir, "manufacturing");
    fresh.labels = vec!["fresh".into()];
    db.insert_source(&caller, &fresh).unwrap();
    let empty = db
        .get_source(&caller, "src_empty")
        .unwrap()
        .expect("source");
    assert_eq!(empty.labels, vec!["fresh".to_owned()]);
    // Non-access config updates still work with data present.
    let mut cfg = watched_source("src_mfg", &dir, "manufacturing");
    cfg.retention_days = 30;
    db.insert_source(&caller, &cfg).unwrap();
    assert_eq!(
        db.get_source(&caller, "src_mfg")
            .unwrap()
            .expect("source")
            .retention_days,
        30
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// R2-F4: databases created before the profile access columns open cleanly
/// (idempotent PRAGMA + ALTER migration) and store/read profiles.
#[test]
fn open_migrates_legacy_source_profiles_columns() {
    let root = fresh_dir("profiles_migration");
    let db_path = root.join("vault/raw.sqlite");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    // 69f0027-era table: five columns, no access triple, one legacy row.
    {
        let legacy = rusqlite::Connection::open(&db_path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE source_profiles (profile_id TEXT PRIMARY KEY, source_id TEXT NOT NULL, schema_hash TEXT NOT NULL, profile_json TEXT NOT NULL, profiled_at TEXT NOT NULL); INSERT INTO source_profiles (profile_id, source_id, schema_hash, profile_json, profiled_at) VALUES ('prf_legacy', 'src_old', 'deadbeef', '{}', '2026-01-01T00:00:00Z')",
            )
            .unwrap();
    }
    let column_names = |path: &std::path::Path| -> Vec<String> {
        let probe = rusqlite::Connection::open(path).unwrap();
        let mut stmt = probe
            .prepare("SELECT name FROM pragma_table_info('source_profiles')")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<String>, _>>()
            .unwrap()
    };
    assert_eq!(column_names(&db_path).len(), 5);
    let db = VaultDb::open(&db_path).unwrap();
    let after = column_names(&db_path);
    for col in ["scope", "labels_json", "clearance_level"] {
        assert!(
            after.iter().any(|c| c == col),
            "missing migrated column {col}"
        );
    }
    // Functional roundtrip on the migrated table (legacy row stays invisible).
    let caller = admin();
    let dir = root.join("mfg");
    std::fs::create_dir_all(&dir).unwrap();
    db.insert_source(&caller, &watched_source("src_mig", &dir, "manufacturing"))
        .unwrap();
    let id = db
        .store_profile(&caller, "src_mig", "{}", "abc123")
        .unwrap();
    let latest = db
        .get_latest_profile(&caller, "src_mig")
        .unwrap()
        .expect("profile");
    assert_eq!(latest.0, id);
    assert_eq!(latest.1, "abc123");
    // Reopen is idempotent.
    drop(db);
    let db2 = VaultDb::open(&db_path).unwrap();
    assert!(db2
        .get_latest_profile(&caller, "src_mig")
        .unwrap()
        .is_some());
    let _ = std::fs::remove_dir_all(&root);
}
