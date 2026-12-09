//! CW-10 nightly digest: per-scope notes, time-bounded kb_facts with
//! supersede, check_numerals grounding, idempotent reruns, clearance taint.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    build_brief, check_numerals, list_digest_runs, run_digest, scan_watched_folder_once,
    upsert_fact, DigestNarrator, DigestReport, FactQuery, NewFact,
};
use support::*;

fn digest_all(
    db: &sovereign_vault::VaultDb,
    audit: &sovereign_safety::audit::AuditLog,
    notes_dir: &std::path::Path,
    scope: &str,
    dates: &[&str],
) -> Vec<DigestReport> {
    let caller = admin();
    dates
        .iter()
        .map(|date| {
            run_digest(db, &caller, notes_dir, Some(audit), Some(scope), date, None).unwrap()
        })
        .collect()
}

fn note_body(notes_dir: &std::path::Path, path: &str) -> String {
    std::fs::read_to_string(notes_dir.join(path)).unwrap()
}

/// Every seeded anomaly lands in its scope's daily note (mfg slice).
#[test]
fn digest_places_manufacturing_anomalies_in_scope_notes() {
    let root = fresh_dir("digest_mfg");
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
    let notes_dir = root.join("vault/notes");
    for report in digest_all(
        &db,
        &audit,
        &notes_dir,
        "manufacturing",
        &["2026-11-15", "2026-11-22", "2026-11-29", "2026-12-04"],
    ) {
        assert_eq!(report.digests_written, 1);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }
    // Each anomaly in its day's note, with entity + value.
    let day15 = note_body(&notes_dir, "manufacturing/daily/2026-11-15.md");
    assert!(
        day15.contains("M-102") && day15.contains("148.5"),
        "temp spike"
    );
    let day22 = note_body(&notes_dir, "manufacturing/daily/2026-11-22.md");
    assert!(
        day22.contains("M-101") && day22.contains("41.2"),
        "cycle spike"
    );
    let day29 = note_body(&notes_dir, "manufacturing/daily/2026-11-29.md");
    assert!(
        day29.contains("M-104") && day29.contains("29"),
        "reject burst"
    );
    let day04 = note_body(&notes_dir, "manufacturing/daily/2026-12-04.md");
    assert!(day04.contains("M-103"), "flatline entity");
    // Entity + metric + index notes exist and link up.
    let ent = note_body(&notes_dir, "manufacturing/entities/M-102.md");
    assert!(ent.contains("[[daily/2026-11-15]]"));
    let met = note_body(&notes_dir, "manufacturing/metrics/head_temp_c.md");
    assert!(met.contains("M-102"));
    let index = note_body(&notes_dir, "manufacturing/index.md");
    assert!(index.contains("daily/2026-11-15"));
    // No cross-scope contamination.
    for path in [
        "manufacturing/daily/2026-11-15.md",
        "manufacturing/entities/M-102.md",
    ] {
        let body = note_body(&notes_dir, path);
        assert!(!body.contains("TRK-"), "{path} leaks cold_chain");
        assert!(!body.contains("STR-"), "{path} leaks retail");
        assert!(!body.contains("SKU-"), "{path} leaks retail");
        assert!(!body.contains("SINV-"), "{path} leaks retail");
    }
    // kb_facts carry the day's stats, supersede-ready: as-of the day reads
    // the day's row out of the four-day supersede chain.
    let facts = db
        .query_facts_as(
            &caller,
            &FactQuery {
                subject: "M-102".to_owned(),
                predicate: Some("daily_max:head_temp_c".to_owned()),
                as_of: Some("2026-11-15".to_owned()),
                scope: Some("manufacturing".to_owned()),
            },
        )
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].object, "148.5");
    assert_eq!(facts[0].source_kind, "digest");
    let _ = std::fs::remove_dir_all(&root);
}

/// Cold-chain slice incl. the quiet-truck gap; retail slice incl. stockout.
#[test]
fn digest_places_cold_chain_and_retail_anomalies() {
    for (set, scope, dates, probes) in [
        (
            "cold_chain",
            "cold_chain",
            ["2026-11-12", "2026-11-19", "2026-11-28", "2026-12-06"].as_slice(),
            [
                ("cold_chain/daily/2026-11-12.md", "TRK-02", "-4.2"),
                ("cold_chain/daily/2026-11-19.md", "TRK-05", "-7.8"),
                ("cold_chain/daily/2026-11-28.md", "TRK-01", "47"),
                ("cold_chain/daily/2026-12-06.md", "TRK-04", "gap"),
            ]
            .as_slice(),
        ),
        (
            "retail",
            "retail",
            ["2026-11-18", "2026-11-25", "2026-12-02", "2026-12-06"].as_slice(),
            [
                ("retail/daily/2026-11-18.md", "STR-02", "61200"),
                ("retail/daily/2026-11-25.md", "STR-03", "0"),
                ("retail/daily/2026-12-02.md", "STR-01", "44"),
            ]
            .as_slice(),
        ),
    ] {
        let root = fresh_dir(&format!("digest_{set}"));
        let dir = root.join(set);
        copy_fixture_set(set, &dir);
        let (db, audit) = open_db_audit(&root);
        let caller = admin();
        scan_watched_folder_once(
            &db,
            &caller,
            Some(&audit),
            &watched_source("src_d", &dir, scope),
        )
        .unwrap();
        let notes_dir = root.join("vault/notes");
        digest_all(&db, &audit, &notes_dir, scope, dates);
        for (path, entity, marker) in probes {
            let body = note_body(&notes_dir, path);
            assert!(body.contains(entity), "{path} missing {entity}");
            assert!(body.contains(marker), "{path} missing {marker}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    // Retail invoice mismatch surfaces through metric stats (max variance).
    let root = fresh_dir("digest_retail_inv");
    let dir = root.join("retail");
    copy_fixture_set("retail", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_d", &dir, "retail"),
    )
    .unwrap();
    let notes_dir = root.join("vault/notes");
    digest_all(&db, &audit, &notes_dir, "retail", &["2026-12-06"]);
    let metric = note_body(&notes_dir, "retail/metrics/variance_inr.md");
    assert!(metric.contains("7300"), "invoice variance in stats");
    assert!(metric.contains("SINV-304"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Changed facts supersede (valid_to + superseded_by); identical reruns are
/// no-ops; facts_at returns the value valid on a past date.
#[test]
fn facts_supersede_on_change_and_read_back_in_time() {
    let root = fresh_dir("facts_supersede");
    let (db, _audit) = open_db_audit(&root);
    let caller = admin();
    let access = sovereign_vault::DocAccess::new("ops", Vec::new(), "internal").unwrap();
    let first = upsert_fact(
        &db,
        &caller,
        &NewFact {
            subject: "E-01".into(),
            predicate: "daily_avg:reading".into(),
            object: "10.5".into(),
            unit: "".into(),
            valid_from: "2026-11-15T00:00:00Z".into(),
            valid_to: None,
            source_kind: "digest".into(),
            source_id: "digest:ops:2026-11-15".into(),
        },
        &access,
    )
    .unwrap();
    // Identical rerun: same id, still one row.
    let same = upsert_fact(
        &db,
        &caller,
        &NewFact {
            subject: "E-01".into(),
            predicate: "daily_avg:reading".into(),
            object: "10.5".into(),
            unit: "".into(),
            valid_from: "2026-11-15T00:00:00Z".into(),
            valid_to: None,
            source_kind: "digest".into(),
            source_id: "digest:ops:2026-11-15".into(),
        },
        &access,
    )
    .unwrap();
    assert_eq!(first, same);
    // Changed value: new row, old row closed and linked.
    let second = upsert_fact(
        &db,
        &caller,
        &NewFact {
            subject: "E-01".into(),
            predicate: "daily_avg:reading".into(),
            object: "11.0".into(),
            unit: "".into(),
            valid_from: "2026-11-16T00:00:00Z".into(),
            valid_to: None,
            source_kind: "digest".into(),
            source_id: "digest:ops:2026-11-16".into(),
        },
        &access,
    )
    .unwrap();
    assert_ne!(first, second);
    let as_of = |date: &str| {
        db.query_facts_as(
            &caller,
            &FactQuery {
                subject: "E-01".to_owned(),
                predicate: Some("daily_avg:reading".to_owned()),
                as_of: Some(date.to_owned()),
                scope: Some("ops".to_owned()),
            },
        )
        .unwrap()
    };
    let past = as_of("2026-11-15");
    assert_eq!(past.len(), 1);
    assert_eq!(past[0].object, "10.5", "facts_at returns superseded value");
    assert_eq!(past[0].valid_to.as_deref(), Some("2026-11-16T00:00:00Z"));
    let now = as_of("2026-11-16");
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].object, "11.0");
    assert!(now[0].valid_to.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// check_numerals: table numbers pass, fabricated numbers fail, dates and
/// entity ids are ignored, units/percents normalize.
#[test]
fn check_numerals_grounds_text_in_facts() {
    let allowed = [148.5, 81.5, 4.0, 120.0];
    let clean = "M-102 head_temp_c max 148.5 (median 81.5) across 4 machines, 120 readings.";
    assert!(check_numerals(clean, &allowed).is_empty());
    let dated = "Daily note 2026-11-15. TRK-04 gap 24h. v2 sensor.";
    assert!(check_numerals(dated, &[]).is_empty());
    let bad = "M-102 head_temp_c max 999.9 across 4 machines.";
    let violations = check_numerals(bad, &allowed);
    assert_eq!(violations, vec!["999.9".to_owned()]);
    let units = "up 4.2% ($1,200 total)";
    assert!(check_numerals(units, &[4.2, 1200.0]).is_empty());
    // CW-11: negatives keep their sign.
    let neg = "Sum -2210.5, low -18.9";
    assert!(check_numerals(neg, &[-2210.5, -18.9]).is_empty());
    assert_eq!(
        check_numerals(neg, &[2210.5, 18.9]),
        vec!["-2210.5".to_owned(), "-18.9".to_owned()]
    );
}

/// A failing narrative is dropped while fact tables survive.
#[test]
fn digest_drops_failing_narrative_keeps_tables() {
    struct Fibber;
    impl DigestNarrator for Fibber {
        fn narrate(
            &self,
            _s: &str,
            _d: &str,
            _a: usize,
            _e: usize,
        ) -> Result<Option<String>, sovereign_types::SovereignError> {
            Ok(Some(
                "Everything peaked at 424242.0 with no issues.".to_owned(),
            ))
        }
    }
    let root = fresh_dir("digest_narrative");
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
    let notes_dir = root.join("vault/notes");
    let fibber = Fibber;
    let report = run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        Some(&fibber),
    )
    .unwrap();
    assert_eq!(report.digests_written, 1);
    let body = note_body(&notes_dir, "manufacturing/daily/2026-11-15.md");
    assert!(
        !body.contains("424242"),
        "fabricated narrative must be dropped"
    );
    assert!(
        body.contains("M-102") && body.contains("148.5"),
        "tables survive"
    );
    assert!(report.warnings.iter().any(|w| w.contains("narrative")));
    let _ = std::fs::remove_dir_all(&root);
}

/// Rerunning a digest is byte-identical (history keyed by date, facts noop).
#[test]
fn digest_rerun_is_idempotent() {
    let root = fresh_dir("digest_idempotent");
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
    let notes_dir = root.join("vault/notes");
    run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        None,
    )
    .unwrap();
    let before: Vec<(String, String)> = [
        "manufacturing/daily/2026-11-15.md",
        "manufacturing/entities/M-102.md",
        "manufacturing/index.md",
    ]
    .into_iter()
    .map(|p| (p.to_owned(), note_body(&notes_dir, p)))
    .collect();
    let facts_before = db
        .query_facts_as(
            &caller,
            &FactQuery {
                subject: "M-102".to_owned(),
                predicate: None,
                as_of: None,
                scope: Some("manufacturing".to_owned()),
            },
        )
        .unwrap()
        .len();
    run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        None,
    )
    .unwrap();
    for (path, body) in before {
        assert_eq!(
            note_body(&notes_dir, &path),
            body,
            "{path} changed on rerun"
        );
    }
    let facts_after = db
        .query_facts_as(
            &caller,
            &FactQuery {
                subject: "M-102".to_owned(),
                predicate: None,
                as_of: None,
                scope: Some("manufacturing".to_owned()),
            },
        )
        .unwrap()
        .len();
    assert_eq!(facts_before, facts_after);
    // Completion recorded per scope+date for scheduler resume.
    let runs = list_digest_runs(&db, &caller).unwrap();
    assert!(runs
        .iter()
        .any(|r| r.scope == "manufacturing" && r.date == "2026-11-15"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Restricted inputs taint the note upward: members lose it, admins keep it.
#[test]
fn restricted_inputs_taint_note_clearance() {
    let root = fresh_dir("digest_taint");
    let dir = root.join("mfg");
    copy_fixture_set("manufacturing", &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    let mut spec = watched_source("src_mfg", &dir, "manufacturing");
    spec.clearance = "restricted".to_owned();
    db.insert_source(&caller, &spec).unwrap();
    scan_watched_folder_once(&db, &caller, Some(&audit), &spec).unwrap();
    let notes_dir = root.join("vault/notes");
    run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        None,
    )
    .unwrap();
    let member = sovereign_vault::Caller::new(
        "usr_mfg",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(db
        .get_note_as(&member, "manufacturing/daily/2026-11-15.md")
        .unwrap()
        .is_none());
    assert!(db
        .get_note_as(&caller, "manufacturing/daily/2026-11-15.md")
        .unwrap()
        .is_some());
    let _ = std::fs::remove_dir_all(&root);
}

/// Brief builder: deterministic sections, llm_used false, ref links.
#[test]
fn brief_builds_deterministically_without_llm() {
    let root = fresh_dir("brief_build");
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
    let notes_dir = root.join("vault/notes");
    run_digest(
        &db,
        &caller,
        &notes_dir,
        Some(&audit),
        Some("manufacturing"),
        "2026-11-15",
        None,
    )
    .unwrap();
    let first = build_brief(&db, &caller, "2026-11-15").unwrap();
    let second = build_brief(&db, &caller, "2026-11-15").unwrap();
    assert_eq!(first.date, "2026-11-15");
    assert!(!first.llm_used);
    assert_eq!(
        serde_json::to_string(&first.sections).unwrap(),
        serde_json::to_string(&second.sections).unwrap()
    );
    let texts: Vec<&str> = first
        .sections
        .iter()
        .flat_map(|s| s.bullets.iter().map(|b| b.text.as_str()))
        .collect();
    assert!(texts.iter().any(|t| t.contains("M-102")), "{texts:?}");
    assert!(first
        .sections
        .iter()
        .flat_map(|s| s.bullets.iter())
        .any(|b| b.ref_.as_deref() == Some("manufacturing/daily/2026-11-15.md")));
    let _ = std::fs::remove_dir_all(&root);
}
