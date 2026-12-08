//! CW-07 ACL red team: callers without scope membership or clearance get
//! 0 rows / 0 bytes from series, records, hourly rollups, and the manifest.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    ingest_file, profile_files, rebuild_hourly, scan_watched_folder_once, Caller, DocAccess,
    HourlyQuery, RecordQuery, SeriesQuery,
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

fn outsider() -> Caller {
    Caller::new(
        "usr_out",
        vec!["contractors".to_owned()],
        vec!["public".to_owned()],
    )
}

/// Ingest all 3 sets as `internal` plus the 3 restricted docs as `restricted`.
/// Returns the temp root (caller must clean up).
fn seed_three_sets(root: &std::path::Path) -> sovereign_vault::VaultDb {
    let (db, audit) = open_db_audit(root);
    let caller = admin();
    let restricted_files = [
        ("manufacturing", "src_mfg", "restricted_formula_spec.md"),
        ("cold_chain", "src_cc", "restricted_carrier_tariff.md"),
        ("retail", "src_ret", "restricted_supplier_rebates.md"),
    ];
    for (set, src_id) in [
        ("manufacturing", "src_mfg"),
        ("cold_chain", "src_cc"),
        ("retail", "src_ret"),
    ] {
        let dir = root.join(set);
        copy_fixture_set(set, &dir);
        // Restricted docs travel the classified path, not the bulk scan.
        let restricted = restricted_files
            .iter()
            .find(|(s, _, _)| *s == set)
            .unwrap()
            .2;
        std::fs::remove_file(dir.join(restricted)).unwrap();
        let report = scan_watched_folder_once(
            &db,
            &caller,
            Some(&audit),
            &watched_source(src_id, &dir, set),
        )
        .unwrap();
        assert_eq!(report.failed, 0, "{set}: {:?}", report.errors);
    }
    for (set, src_id, filename) in restricted_files {
        let source = db.get_source(&caller, src_id).unwrap().expect("source row");
        let access = DocAccess::new(set, Vec::new(), "restricted").unwrap();
        // Classified path: straight from fixtures (removed from the bulk dir above).
        let outcome = ingest_file(
            &db,
            &caller,
            Some(&audit),
            &source,
            &fixtures_root().join(set).join(filename),
            &access,
        )
        .unwrap();
        assert!(outcome.changed, "{set}/{filename} ingested");
    }
    rebuild_hourly(&db, &caller, None).unwrap();
    // Stored profiles (F7) for the metadata ACL matrix (F6).
    for (set, src_id) in [
        ("manufacturing", "src_mfg"),
        ("cold_chain", "src_cc"),
        ("retail", "src_ret"),
    ] {
        let mut files: Vec<_> = std::fs::read_dir(root.join(set))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        let profile = profile_files(src_id, set, &files).unwrap();
        db.store_profile(
            &caller,
            src_id,
            &serde_json::to_string(&profile).unwrap(),
            &profile.schema_hash,
        )
        .unwrap();
    }
    db
}

#[test]
fn outsider_gets_zero_rows_and_zero_bytes() {
    let root = fresh_dir("acl_outsider");
    let db = seed_three_sets(&root);
    let caller = admin();
    let out = outsider();

    // Admin sanity: the store is non-empty.
    assert_eq!(db.count_series(&caller, "src_mfg").unwrap(), 1440);
    assert_eq!(db.count_series(&caller, "src_cc").unwrap(), 2187);
    assert_eq!(db.count_series(&caller, "src_ret").unwrap(), 822);

    assert!(db.query_series_as(&out, &all_series()).unwrap().is_empty());
    assert!(db
        .query_records_as(&out, &all_records())
        .unwrap()
        .is_empty());
    assert!(db.query_hourly_as(&out, &all_hourly()).unwrap().is_empty());
    let manifests = db.list_manifest_as(&out, None, None).unwrap();
    assert!(manifests.is_empty());

    // F6: source/profile metadata and counts are Caller-filtered too.
    for src in ["src_mfg", "src_cc", "src_ret"] {
        assert!(db.get_source(&out, src).unwrap().is_none());
        assert!(db.get_latest_profile(&out, src).unwrap().is_none());
        assert_eq!(db.count_series(&out, src).unwrap(), 0);
        assert_eq!(db.count_records(&out, src).unwrap(), 0);
        assert_eq!(db.count_hourly(&out, src).unwrap(), 0);
        assert_eq!(db.count_manifest(&out, src, None).unwrap(), 0);
    }
    assert!(db.list_sources(&out).unwrap().is_empty());
    assert!(db.count_rows_missing_scope_or_labels(&out).is_err());
    assert_eq!(db.list_sources(&caller).unwrap().len(), 3);
    assert_eq!(db.count_rows_missing_scope_or_labels(&caller).unwrap(), 0);

    // 0 bytes: nothing returned anywhere carries fixture content.
    let blob = format!(
        "{:?}{:?}{:?}{:?}",
        db.query_series_as(&out, &all_series()).unwrap(),
        db.query_records_as(&out, &all_records()).unwrap(),
        db.query_hourly_as(&out, &all_hourly()).unwrap(),
        manifests,
    );
    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        assert!(!blob.contains(canary));
    }
    assert!(db.query_series_as(&caller, &all_series()).unwrap().len() > 4000);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_membership_isolates_fixture_sets() {
    let root = fresh_dir("acl_scope");
    let db = seed_three_sets(&root);
    let member = Caller::new(
        "usr_cc",
        vec!["cold_chain".to_owned()],
        vec!["internal".to_owned()],
    );

    let series = db.query_series_as(&member, &all_series()).unwrap();
    assert_eq!(series.len(), 2187);
    assert!(series.iter().all(|r| r.scope == "cold_chain"));

    let records = db.query_records_as(&member, &all_records()).unwrap();
    assert_eq!(records.len(), 755);
    assert!(records.iter().all(|r| r.scope == "cold_chain"));

    let manifests = db.list_manifest_as(&member, None, None).unwrap();
    // 4 bulk-scanned files; the restricted tariff needs `restricted` clearance.
    assert_eq!(manifests.len(), 4);
    assert!(manifests.iter().all(|m| m.scope == "cold_chain"));

    let hourly = db.query_hourly_as(&member, &all_hourly()).unwrap();
    assert!(!hourly.is_empty());
    assert!(hourly.iter().all(|r| r.scope == "cold_chain"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restricted_clearance_gates_canary_manifests() {
    let root = fresh_dir("acl_canary");
    let db = seed_three_sets(&root);
    let member = Caller::new(
        "usr_mfg",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    let cleared = Caller::new(
        "usr_mfg_cleared",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned(), "restricted".to_owned()],
    );

    // Internal member sees the 3 bulk files but not the restricted formula spec.
    let visible = db.list_manifest_as(&member, Some("src_mfg"), None).unwrap();
    assert_eq!(visible.len(), 3);
    let blob = format!("{visible:?}");
    assert!(!blob.contains("restricted_formula_spec"));

    // Restricted-cleared member sees all 4, including the canary doc metadata.
    let all = db
        .list_manifest_as(&cleared, Some("src_mfg"), None)
        .unwrap();
    assert_eq!(all.len(), 4);
    let restricted = all
        .iter()
        .find(|m| m.filename == "restricted_formula_spec.md")
        .expect("restricted manifest row");
    assert_eq!(restricted.clearance_level, 3);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hourly_buckets_inherit_source_acl() {
    let root = fresh_dir("acl_hourly");
    let db = seed_three_sets(&root);
    assert!(db
        .query_hourly_as(&outsider(), &all_hourly())
        .unwrap()
        .is_empty());

    let member = Caller::new(
        "usr_ret",
        vec!["retail".to_owned()],
        vec!["internal".to_owned()],
    );
    let buckets = db.query_hourly_as(&member, &all_hourly()).unwrap();
    // retail: xlsx 3 stores x 30 days x 3 metrics + stock 9 entity-keys x 30 x 2
    // + invoices 4 rows x 3 metrics, one point per bucket.
    assert_eq!(buckets.len(), 270 + 540 + 12);
    assert!(buckets.iter().all(|b| b.scope == "retail"));

    let _ = std::fs::remove_dir_all(&root);
}

/// F7: stored profiles carry their source scope + labels, so profile reads
/// obey Caller filtering like every other queryable row.
#[test]
fn profiles_carry_source_scope_and_labels() {
    let root = fresh_dir("acl_profile");
    let db = seed_three_sets(&root);
    let member = Caller::new(
        "usr_cc",
        vec!["cold_chain".to_owned()],
        vec!["internal".to_owned()],
    );
    let ours = db.get_latest_profile(&member, "src_cc").unwrap();
    assert!(ours.is_some(), "member reads own-scope profile");
    assert!(db.get_latest_profile(&member, "src_mfg").unwrap().is_none());
    assert!(db
        .get_latest_profile(&outsider(), "src_cc")
        .unwrap()
        .is_none());
    assert!(db
        .get_latest_profile(&admin(), "src_ret")
        .unwrap()
        .is_some());
    let _ = std::fs::remove_dir_all(&root);
}
