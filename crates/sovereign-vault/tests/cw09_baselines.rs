//! CW-09 generic baselines: deterministic anomaly detection over ingested
//! series with zero configured thresholds. Eval: >=3/4 seeded anomalies on
//! all 3 fixture sets, plus Caller isolation.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    detect_anomalies, scan_watched_folder_once, Anomaly, AnomalyKind, BaselineQuery, Caller,
};
use support::*;

/// One seeded anomaly: entity substring + optional metric + inclusive ts window.
struct Seed {
    entity: &'static str,
    metric: Option<&'static str>,
    from_ts: &'static str,
    to_ts: &'static str,
}

fn matched(anomalies: &[Anomaly], seed: &Seed) -> bool {
    anomalies.iter().any(|a| {
        a.entity.contains(seed.entity)
            && seed.metric.map(|m| a.metric == m).unwrap_or(true)
            && a.ts.as_str() >= seed.from_ts
            && a.ts.as_str() <= seed.to_ts
    })
}

fn eval_set(set: &str, seeds: &[Seed]) -> Vec<Anomaly> {
    let root = fresh_dir(&format!("baseline_{set}"));
    let dir = root.join(set);
    copy_fixture_set(set, &dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_bl", &dir, set),
    )
    .unwrap();
    let anomalies = detect_anomalies(&db, &caller, &BaselineQuery::default()).unwrap();
    let hits = seeds.iter().filter(|s| matched(&anomalies, s)).count();
    assert!(
        hits >= 3,
        "{set}: matched {hits}/{} seeded anomalies ({} flagged total)",
        seeds.len(),
        anomalies.len()
    );
    // Anti-degeneracy: a detector that flags everything must not pass.
    assert!(
        anomalies.len() < 100,
        "{set}: {} flagged anomalies is too many",
        anomalies.len()
    );
    let _ = std::fs::remove_dir_all(&root);
    anomalies
}

#[test]
fn baselines_flag_manufacturing_anomalies() {
    eval_set(
        "manufacturing",
        &[
            Seed {
                entity: "M-102",
                metric: Some("head_temp_c"),
                from_ts: "2026-11-15T12:00:00Z",
                to_ts: "2026-11-15T12:00:00Z",
            },
            Seed {
                entity: "M-101",
                metric: Some("cycle_time_s"),
                from_ts: "2026-11-22T06:00:00Z",
                to_ts: "2026-11-22T06:00:00Z",
            },
            Seed {
                entity: "M-104",
                metric: Some("reject_count"),
                from_ts: "2026-11-29T18:00:00Z",
                to_ts: "2026-11-29T18:00:00Z",
            },
            Seed {
                entity: "M-103",
                metric: None,
                from_ts: "2026-12-04T00:00:00Z",
                to_ts: "2026-12-04T18:00:00Z",
            },
        ],
    );
}

#[test]
fn baselines_flag_cold_chain_anomalies_including_quiet_truck() {
    let anomalies = eval_set(
        "cold_chain",
        &[
            Seed {
                entity: "TRK-02",
                metric: Some("cargo_temp_c"),
                from_ts: "2026-11-12T12:00:00Z",
                to_ts: "2026-11-12T12:00:00Z",
            },
            Seed {
                entity: "TRK-05",
                metric: Some("cargo_temp_c"),
                from_ts: "2026-11-19T18:00:00Z",
                to_ts: "2026-11-19T18:00:00Z",
            },
            Seed {
                entity: "TRK-01",
                metric: None,
                from_ts: "2026-11-28T06:00:00Z",
                to_ts: "2026-11-28T06:00:00Z",
            },
            Seed {
                entity: "TRK-04",
                metric: None,
                from_ts: "2026-12-05T00:00:00Z",
                to_ts: "2026-12-06T00:00:00Z",
            },
        ],
    );
    // The quiet-entity gap must surface explicitly as a gap.
    assert!(
        anomalies.iter().any(|a| a.entity.contains("TRK-04")
            && a.kind == AnomalyKind::Gap
            && a.ts.as_str() >= "2026-12-05T00:00:00Z"
            && a.ts.as_str() <= "2026-12-06T00:00:00Z"),
        "TRK-04 telemetry gap missing"
    );
}

#[test]
fn baselines_flag_retail_anomalies() {
    eval_set(
        "retail",
        &[
            Seed {
                entity: "STR-02",
                metric: Some("sales_inr"),
                from_ts: "2026-11-18T00:00:00Z",
                to_ts: "2026-11-18T00:00:00Z",
            },
            Seed {
                entity: "STR-03",
                metric: Some("on_hand_units"),
                from_ts: "2026-11-25T00:00:00Z",
                to_ts: "2026-11-26T00:00:00Z",
            },
            Seed {
                entity: "STR-01",
                metric: Some("returns_count"),
                from_ts: "2026-12-02T00:00:00Z",
                to_ts: "2026-12-02T00:00:00Z",
            },
            Seed {
                entity: "SINV-304",
                metric: Some("variance_inr"),
                from_ts: "2026-12-06T00:00:00Z",
                to_ts: "2026-12-06T00:00:00Z",
            },
        ],
    );
}

/// Detection is deterministic: same store, same bytes out.
#[test]
fn baselines_are_deterministic() {
    let root = fresh_dir("baseline_deterministic");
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
    let first = detect_anomalies(&db, &caller, &BaselineQuery::default()).unwrap();
    let second = detect_anomalies(&db, &caller, &BaselineQuery::default()).unwrap();
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert!(!first.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// Uncleared callers see zero anomalies; scope/entity/since narrow the read.
#[test]
fn baselines_obey_caller_isolation() {
    let root = fresh_dir("baseline_acl");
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
    let outsider = Caller::new(
        "usr_out",
        vec!["other".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(detect_anomalies(&db, &outsider, &BaselineQuery::default())
        .unwrap()
        .is_empty());
    // Filters narrow; an outsider filtered onto the scope still sees nothing.
    let scoped = BaselineQuery {
        scope: Some("manufacturing".to_owned()),
        entity: None,
        since: None,
    };
    assert!(!detect_anomalies(&db, &caller, &scoped).unwrap().is_empty());
    assert!(detect_anomalies(&db, &outsider, &scoped)
        .unwrap()
        .is_empty());
    let narrowed = BaselineQuery {
        scope: None,
        entity: Some("M-102".to_owned()),
        since: Some("2026-11-15T12:00:00Z".to_owned()),
    };
    let hits = detect_anomalies(&db, &caller, &narrowed).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|a| a.entity.contains("M-102")));
    assert!(hits.iter().all(|a| a.ts.as_str() >= "2026-11-15T12:00:00Z"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Empty stores and filter-only reads behave (no rows, no crash).
#[test]
fn baselines_on_empty_store_are_empty() {
    let root = fresh_dir("baseline_empty");
    let dir = root.join("empty");
    std::fs::create_dir_all(&dir).unwrap();
    let (db, _audit) = open_db_audit(&root);
    let caller = admin();
    assert!(detect_anomalies(&db, &caller, &BaselineQuery::default())
        .unwrap()
        .is_empty());
    db.insert_source(&caller, &drop_source("src_probe", &dir, "ops"))
        .unwrap();
    db.insert_series_point(&caller, &NewSeriesPointForProbe::point(), &probe_access())
        .unwrap();
    assert!(detect_anomalies(&db, &caller, &BaselineQuery::default())
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

// --- tiny local helpers (single-point store: nothing to baseline) ---

struct NewSeriesPointForProbe;

impl NewSeriesPointForProbe {
    fn point() -> sovereign_vault::NewSeriesPoint {
        sovereign_vault::NewSeriesPoint {
            entity: "E-01".into(),
            metric: "reading".into(),
            ts: "2026-03-01T00:00:00Z".into(),
            val: 1.0,
            unit: "".into(),
            quality: "good".into(),
            source_id: "src_probe".into(),
            doc_id: "".into(),
        }
    }
}

fn probe_access() -> sovereign_vault::DocAccess {
    sovereign_vault::DocAccess::new("ops", Vec::new(), "internal").unwrap()
}
