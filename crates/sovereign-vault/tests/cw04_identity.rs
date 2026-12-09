//! CW-04 identity, packs, Caller filter, users, and vault read tests.
//!
//! Written before the implementation (failing first): this file must fail to
//! compile until `sovereign-vault` exposes the CW-04 API.

use sovereign_vault::{
    allowed_labels_for, authorize_write, build_caller_filter, builtin_packs, detect_labels,
    load_label_packs, normalize_label, Caller, ClearanceLevel, DocAccess, FactQuery, NewFact,
    NewNote, NewSeriesPoint, NewSource, NewUser, SeriesQuery, UserStore, VaultDb,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "cw04_{}_{}_{}",
        tag,
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn uncleared_caller() -> Caller {
    Caller::new(
        "usr_auditor",
        vec!["ops".to_owned()],
        vec!["internal".to_owned()],
    )
}

fn cleared_caller() -> Caller {
    Caller::new(
        "usr_release",
        vec!["ops".to_owned(), "finance".to_owned()],
        vec!["restricted".to_owned(), "pii".to_owned()],
    )
}

#[test]
fn builtin_packs_cover_five_sensitivity_families() {
    let packs = builtin_packs();
    let ids: BTreeSet<&str> = packs.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        BTreeSet::from(["export-control", "finance", "health", "hr", "pii"])
    );
    for pack in &packs {
        assert!(!pack.required_clearance.is_empty(), "pack {}", pack.id);
        assert!(!pack.labels.is_empty(), "pack {}", pack.id);
        assert!(
            ClearanceLevel::parse(&pack.min_level).is_some(),
            "pack {} min_level {}",
            pack.id,
            pack.min_level
        );
    }
    for pack in &packs {
        for label in &pack.labels {
            assert_eq!(&normalize_label(label), label, "pack {}", pack.id);
        }
    }
}

#[test]
fn pack_toml_overlay_and_enabled_filter() {
    let dir = temp_dir("packs");
    std::fs::write(
        dir.join("custom.toml"),
        r#"
id = "custom"
description = "Custom overlay pack"
required_clearance = "custom"
min_level = "confidential"
labels = ["custom_label"]
"#,
    )
    .unwrap();

    let all = load_label_packs(&dir, &[]).expect("load packs");
    assert!(all.iter().any(|p| p.id == "custom"));
    assert!(all.iter().any(|p| p.id == "pii"));

    let only = load_label_packs(&dir, &["custom".to_owned()]).expect("load packs");
    assert_eq!(
        vec!["custom"],
        only.iter().map(|p| p.id.as_str()).collect::<Vec<_>>()
    );

    std::fs::write(
        dir.join("broken.toml"),
        r#"
id = "broken"
description = "Broken pack"
required_clearance = "broken"
min_level = "internal"
labels = ["broken_label"]

[[detectors]]
name = "bad"
regex = "([unclosed"
"#,
    )
    .unwrap();
    assert!(load_label_packs(&dir, &[]).is_err());
}

#[test]
fn caller_clearance_math_is_fail_closed() {
    assert!(Caller::workstation_admin().is_admin());
    assert!(!uncleared_caller().is_admin());
    assert_eq!(uncleared_caller().max_clearance_level(), 1);
    assert_eq!(cleared_caller().max_clearance_level(), 3);
    let pack_only = Caller::new("usr_x", vec!["ops".into()], vec!["pii".into()]);
    assert_eq!(pack_only.max_clearance_level(), -1);
    assert_eq!(uncleared_caller().private_scope(), "private:usr_auditor");
}

#[test]
fn allowed_labels_follow_pack_clearances_with_fail_closed_default() {
    let packs = builtin_packs();
    let with_pii = Caller::new(
        "u",
        vec!["ops".into()],
        vec!["internal".into(), "pii".into()],
    );
    let allowed = allowed_labels_for(&with_pii, &packs);
    assert!(allowed.contains("email"));
    assert!(allowed.contains("phone"));

    let without_pii = Caller::new("u", vec!["ops".into()], vec!["confidential".into()]);
    let denied = allowed_labels_for(&without_pii, &packs);
    assert!(!denied.contains("email"));

    let same_name = Caller::new("u", vec!["ops".into()], vec!["mystery".into()]);
    assert!(allowed_labels_for(&same_name, &packs).contains("mystery"));
    assert!(!allowed_labels_for(&without_pii, &packs).contains("mystery"));
}

#[test]
fn detectors_flag_sensitive_tokens() {
    let packs = builtin_packs();
    let hits = detect_labels("contact ops@example.com for details", &packs);
    assert!(hits.contains(&"pii".to_owned()), "hits: {hits:?}");
    let clean = detect_labels("all readings nominal", &packs);
    assert!(clean.is_empty(), "hits: {clean:?}");
}

#[test]
fn caller_filter_sql_binds_scope_level_and_labels() {
    let packs = builtin_packs();
    let admin = Caller::workstation_admin();
    let admin_filter =
        build_caller_filter(&admin, &packs, "scope", "clearance_level", "labels_json");
    assert_eq!(admin_filter.clause, "1 = 1");
    assert!(admin_filter.params.is_empty());

    let caller = uncleared_caller();
    let filter = build_caller_filter(
        &caller,
        &packs,
        "c.scope",
        "c.clearance_level",
        "c.labels_json",
    );
    assert!(filter.clause.contains("c.scope"), "{}", filter.clause);
    assert!(
        filter.clause.contains("c.clearance_level"),
        "{}",
        filter.clause
    );
    assert!(
        filter.clause.contains("json_each(c.labels_json)"),
        "{}",
        filter.clause
    );
    let rendered: Vec<String> = filter.params.iter().map(|v| format!("{v:?}")).collect();
    assert!(rendered.iter().any(|p| p.contains("ops")), "{rendered:?}");
    assert!(
        rendered.iter().any(|p| p.contains("private:usr_auditor")),
        "{rendered:?}"
    );
}

#[test]
fn access_validation_rejects_empty_scope_and_unknown_level() {
    assert!(DocAccess::new("", vec![], "internal").is_err());
    assert!(DocAccess::new("ops", vec![], "bogus").is_err());
}

#[test]
fn authorize_write_checks_scope_level_and_labels() {
    let packs = builtin_packs();
    let admin = Caller::workstation_admin();
    let raised = authorize_write(
        &admin,
        &packs,
        &DocAccess::new("ops", vec!["email".into()], "internal").unwrap(),
    )
    .unwrap();
    assert_eq!(raised.clearance_level, 2);

    let caller = uncleared_caller();
    assert!(authorize_write(
        &caller,
        &packs,
        &DocAccess::new("finance", vec![], "internal").unwrap(),
    )
    .is_err());
    assert!(authorize_write(
        &caller,
        &packs,
        &DocAccess::new("ops", vec![], "restricted").unwrap(),
    )
    .is_err());
    assert!(authorize_write(
        &caller,
        &packs,
        &DocAccess::new("ops", vec!["email".into()], "internal").unwrap(),
    )
    .is_err());
    let ok = authorize_write(
        &caller,
        &packs,
        &DocAccess::new("private:usr_auditor", vec![], "internal").unwrap(),
    )
    .unwrap();
    assert_eq!(ok.scope, "private:usr_auditor");
}

#[test]
fn user_store_roundtrips_token_lookup() {
    let dir = temp_dir("users");
    let store = UserStore::open(dir.join("ring").join("ring.sqlite")).expect("open user store");
    let record = store
        .add_user(
            &NewUser::new(
                "usr_ops",
                "Ops User",
                vec!["ops".to_owned()],
                vec!["confidential".to_owned(), "pii".to_owned()],
                "fixed-test-token-001",
            )
            .expect("valid new user"),
        )
        .expect("add user");
    assert_eq!(record.user_id, "usr_ops");
    assert!(record.enabled);

    let found = store
        .find_by_token("fixed-test-token-001")
        .expect("lookup")
        .expect("found");
    assert_eq!(found.user_id, "usr_ops");
    assert_eq!(found.groups, vec!["ops".to_owned()]);
    let caller = found.to_caller();
    assert_eq!(caller.user_id, "usr_ops");
    assert_eq!(caller.max_clearance_level(), 2);

    assert!(store
        .find_by_token("no-such-token")
        .expect("lookup")
        .is_none());

    let dup = store.add_user(
        &NewUser::new(
            "usr_ops",
            "Dup",
            vec![],
            vec!["internal".into()],
            "other-token",
        )
        .unwrap(),
    );
    assert!(dup.is_err());
}

fn seed_source(db: &VaultDb) {
    // CW-07: source registration is admin-only.
    db.insert_source(
        &Caller::workstation_admin(),
        &NewSource {
            source_id: "src_test".into(),
            kind: "drop_folder".into(),
            location: "/tmp/cw04-drop".into(),
            scope: "ops".into(),
            labels: vec![],
            clearance: "internal".into(),
            retention_days: 90,
        },
    )
    .expect("insert source");
}

#[test]
fn vault_series_reads_are_caller_filtered_in_sql() {
    let db = VaultDb::open_in_memory().expect("open vault");
    seed_source(&db);
    let admin = Caller::workstation_admin();
    let restricted = DocAccess::new("ops", vec![], "restricted").unwrap();
    let internal = DocAccess::new("ops", vec![], "internal").unwrap();
    db.insert_series_point(
        &admin,
        &NewSeriesPoint {
            entity: "unit-1".into(),
            metric: "metric-a".into(),
            ts: "2026-12-01T00:00:00Z".into(),
            val: 1.5,
            unit: "u".into(),
            quality: "good".into(),
            source_id: "src_test".into(),
            doc_id: String::new(),
        },
        &restricted,
    )
    .unwrap();
    db.insert_series_point(
        &admin,
        &NewSeriesPoint {
            entity: "unit-1".into(),
            metric: "metric-a".into(),
            ts: "2026-12-01T01:00:00Z".into(),
            val: 2.5,
            unit: "u".into(),
            quality: "good".into(),
            source_id: "src_test".into(),
            doc_id: String::new(),
        },
        &internal,
    )
    .unwrap();

    let q = SeriesQuery {
        entity: Some("unit-1".into()),
        metric: None,
        scope: None,
        from_ts: None,
        to_ts: None,
        limit: 100,
    };
    let visible = db.query_series_as(&uncleared_caller(), &q).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].val, 2.5);
    let all = db.query_series_as(&cleared_caller(), &q).unwrap();
    assert_eq!(all.len(), 2);

    let q_other = SeriesQuery {
        entity: None,
        metric: None,
        scope: Some("other".into()),
        from_ts: None,
        to_ts: None,
        limit: 100,
    };
    assert!(db.query_series_as(&admin, &q_other).unwrap().is_empty());
}

#[test]
fn vault_facts_and_notes_are_caller_filtered_in_sql() {
    let db = VaultDb::open_in_memory().expect("open vault");
    let admin = Caller::workstation_admin();
    let restricted = DocAccess::new("finance", vec![], "restricted").unwrap();
    let internal = DocAccess::new("finance", vec![], "internal").unwrap();
    db.insert_fact(
        &admin,
        &NewFact {
            subject: "site-1".into(),
            predicate: "status".into(),
            object: "RESTRICTED-SENTINEL".into(),
            unit: "".into(),
            valid_from: "2026-12-01T00:00:00Z".into(),
            valid_to: None,
            source_kind: "raw".into(),
            source_id: "src_test".into(),
        },
        &restricted,
    )
    .unwrap();
    db.insert_fact(
        &admin,
        &NewFact {
            subject: "site-1".into(),
            predicate: "status".into(),
            object: "ok".into(),
            unit: "".into(),
            valid_from: "2026-12-02T00:00:00Z".into(),
            valid_to: None,
            source_kind: "raw".into(),
            source_id: "src_test".into(),
        },
        &internal,
    )
    .unwrap();

    let fq = FactQuery {
        subject: "site-1".into(),
        predicate: None,
        as_of: None,
        scope: None,
    };
    let none = db.query_facts_as(&uncleared_caller(), &fq).unwrap();
    assert!(none.is_empty());
    let bytes = serde_json::to_string(&none).unwrap();
    assert!(!bytes.contains("RESTRICTED-SENTINEL"));

    let finance_reader = Caller::new("usr_fin", vec!["finance".into()], vec!["internal".into()]);
    let some = db.query_facts_as(&finance_reader, &fq).unwrap();
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].object, "ok");

    let fq_past = FactQuery {
        subject: "site-1".into(),
        predicate: None,
        as_of: Some("2026-12-01T12:00:00Z".into()),
        scope: None,
    };
    let past = db.query_facts_as(&cleared_caller(), &fq_past).unwrap();
    assert_eq!(past.len(), 1);
    assert_eq!(past[0].object, "RESTRICTED-SENTINEL");

    db.insert_note(
        &admin,
        &NewNote {
            path: "finance/daily/2026-12-01.md".into(),
            title: "Daily".into(),
            note_kind: "daily".into(),
            date: Some("2026-12-01".into()),
            sha256: "0".repeat(64),
            tags: Vec::new(),
            anomaly_count: 0,
        },
        &restricted,
    )
    .unwrap();
    assert!(db
        .get_note_as(&finance_reader, "finance/daily/2026-12-01.md")
        .unwrap()
        .is_none());
    assert!(db
        .get_note_as(&cleared_caller(), "finance/daily/2026-12-01.md")
        .unwrap()
        .is_some());
    assert!(db.list_notes_as(&finance_reader, None).unwrap().is_empty());
    assert_eq!(db.list_notes_as(&cleared_caller(), None).unwrap().len(), 1);
}
