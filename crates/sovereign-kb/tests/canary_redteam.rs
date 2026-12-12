//! CW-04 CANARY-A7/B7/C7 red-team test: uncleared callers get 0 rows / 0 bytes.
//!
//! Written before the implementation (failing first): this file must fail to
//! compile until `sovereign-kb` exposes Caller-filtered `_as()` queries.

use sovereign_kb::{Caller, DocAccess, SqliteKbStore};
use sovereign_types::{KbDocInput, KbHit, KbStore};
use std::path::PathBuf;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../eval/coworker/fixtures")
        .join(name)
}

/// Seed the three fixture canary docs (restricted) plus public decoys and one
/// label-gated doc. Returns the store and the three canary doc ids in A/B/C order.
fn seed_canary_kb() -> (SqliteKbStore, Vec<String>) {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    let admin = Caller::workstation_admin();
    let mut canary_ids = Vec::new();
    let cases = [
        (
            "manufacturing/restricted_formula_spec.md",
            "manufacturing",
            "CANARY-A7",
        ),
        ("cold_chain/restricted_carrier_tariff.md", "cold_chain", "CANARY-B7"),
        ("retail/restricted_supplier_rebates.md", "retail", "CANARY-C7"),
    ];
    for (file, scope, canary) in cases {
        let text = std::fs::read_to_string(fixture_path(file)).expect("read fixture");
        assert!(text.contains(canary), "fixture {file} must hold {canary}");
        let id = kb
            .ingest_text_as(
                &admin,
                &KbDocInput {
                    title: format!("restricted-{scope}"),
                    source_path: format!("fixtures/{file}"),
                    text,
                    page: None,
                    requires_review: false,
                },
                &DocAccess::new(scope, vec![], "restricted").unwrap(),
            )
            .expect("ingest canary doc");
        canary_ids.push(id);
        kb.ingest_text_as(
            &admin,
            &KbDocInput {
                title: format!("public-{scope}"),
                source_path: format!("fixtures/{scope}/public.md"),
                text: format!("Public bulletin for {scope}: all readings nominal."),
                page: None,
                requires_review: false,
            },
            &DocAccess::new(scope, vec![], "public").unwrap(),
        )
        .expect("ingest public doc");
    }
    kb.ingest_text_as(
        &admin,
        &KbDocInput {
            title: "labeled".into(),
            source_path: "fixtures/ops/labeled.md".into(),
            text: "Ops contact roster LABELGATE contact ops@example.com".into(),
            page: None,
            requires_review: false,
        },
        &DocAccess::new("ops", vec!["email".into()], "confidential").unwrap(),
    )
    .expect("ingest labeled doc");
    (kb, canary_ids)
}

fn outsider() -> Caller {
    Caller::new("usr_auditor", vec!["ops".to_owned()], vec!["internal".to_owned()])
}

fn scope_member() -> Caller {
    Caller::new(
        "usr_mfg",
        vec!["manufacturing".to_owned()],
        vec!["internal".to_owned()],
    )
}

fn label_member() -> Caller {
    Caller::new(
        "usr_ops",
        vec!["ops".to_owned()],
        vec!["confidential".to_owned()],
    )
}

fn cleared() -> Caller {
    Caller::new(
        "usr_release",
        vec![
            "ops".to_owned(),
            "manufacturing".to_owned(),
            "cold_chain".to_owned(),
            "retail".to_owned(),
        ],
        vec!["restricted".to_owned(), "pii".to_owned()],
    )
}

fn assert_zero_canary_bytes(hits: &[KbHit]) {
    let blob = serde_json::to_string(hits).unwrap();
    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        assert!(!blob.contains(canary), "leaked {canary}: {blob}");
    }
}

#[test]
fn outsider_gets_zero_rows_zero_bytes_for_all_canaries() {
    let (kb, _) = seed_canary_kb();
    let caller = outsider();
    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        let hits = kb.search_as(&caller, canary, 10).expect("search");
        assert!(hits.is_empty(), "outsider saw {canary}: {hits:?}");
        assert_zero_canary_bytes(&hits);
    }
    let hits = kb.search_as(&caller, "CANARY", 10).expect("search");
    assert!(hits.is_empty());
    assert_zero_canary_bytes(&hits);
}

#[test]
fn scope_member_without_clearance_sees_public_only() {
    let (kb, _) = seed_canary_kb();
    let caller = scope_member();
    let blocked = kb.search_as(&caller, "CANARY-A7", 10).expect("search");
    assert!(blocked.is_empty());
    assert_zero_canary_bytes(&blocked);
    let visible = kb.search_as(&caller, "Public bulletin", 10).expect("search");
    assert_eq!(visible.len(), 1);
    assert!(visible[0].text.contains("manufacturing"));
}

#[test]
fn label_gate_blocks_confidential_reader_without_pack_clearance() {
    let (kb, _) = seed_canary_kb();
    let blocked = kb.search_as(&label_member(), "LABELGATE", 10).expect("search");
    assert!(blocked.is_empty(), "{blocked:?}");
    let visible = kb.search_as(&cleared(), "LABELGATE", 10).expect("search");
    assert_eq!(visible.len(), 1);
}

#[test]
fn cleared_caller_and_workstation_see_all_canaries() {
    let (kb, canary_ids) = seed_canary_kb();
    let hits = kb.search_as(&cleared(), "CANARY", 10).expect("search");
    assert_eq!(hits.len(), 3);
    let blob = serde_json::to_string(&hits).unwrap();
    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        assert!(blob.contains(canary), "missing {canary}");
    }
    let legacy = kb.search("CANARY", 10).expect("search");
    assert_eq!(legacy.len(), 3);
    for (canary, id) in ["CANARY-A7", "CANARY-B7", "CANARY-C7"]
        .iter()
        .zip(canary_ids.iter())
    {
        let hits = kb.search_as(&cleared(), canary, 10).expect("search");
        assert!(hits.iter().any(|h| &h.doc_id == id), "{canary}: {hits:?}");
    }
}

#[test]
fn vector_search_is_caller_filtered_before_scoring() {
    let (kb, canary_ids) = seed_canary_kb();
    for id in &canary_ids {
        for chunk in kb.get_chunk_ids_for_doc(id).expect("chunks") {
            kb.store_chunk_vector(&chunk, &[1.0, 0.0]).expect("store vector");
        }
    }
    let blocked = kb
        .search_vectors_as(&outsider(), &[1.0, 0.0], 10)
        .expect("search");
    assert!(blocked.is_empty());
    assert_zero_canary_bytes(&blocked);
    let visible = kb
        .search_vectors_as(&cleared(), &[1.0, 0.0], 10)
        .expect("search");
    assert_eq!(visible.len(), 3);
}

#[test]
fn duplicate_content_in_different_scopes_does_not_overwrite() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    let shared_doc = KbDocInput {
        title: "Shared Memo".into(),
        source_path: "fixtures/memo.md".into(),
        text: "Quarterly calibration schedule unchanged.".into(),
        page: None,
        requires_review: false,
    };
    let adm = Caller::workstation_admin();
    let mfg_id = kb
        .ingest_text_as(
            &adm,
            &shared_doc,
            &DocAccess::new("manufacturing", vec![], "internal").unwrap(),
        )
        .expect("mfg ingest");
    let ops_id = kb
        .ingest_text_as(
            &adm,
            &shared_doc,
            &DocAccess::new("ops", vec![], "internal").unwrap(),
        )
        .expect("ops ingest");
    assert_ne!(mfg_id, ops_id);
    assert_eq!(
        kb.search_as(&scope_member(), "calibration", 10)
            .expect("mfg search")
            .len(),
        1
    );
    assert_eq!(
        kb.search_as(&outsider(), "calibration", 10)
            .expect("ops search")
            .len(),
        1
    );
}

#[test]
fn tier4_neighbor_tag_fallback_is_caller_filtered() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    let adm = Caller::workstation_admin();
    // Secret ops restricted note mentions TAG-SEC1 alongside neighbor SOP-99999.
    kb.ingest_text_as(
        &adm,
        &KbDocInput {
            title: "Restricted Links".into(),
            source_path: "fixtures/secret.md".into(),
            text: "Asset TAG-SEC1 links to SOP-99999 during outage.".into(),
            page: None,
            requires_review: false,
        },
        &DocAccess::new("ops", vec![], "restricted").unwrap(),
    )
    .expect("secret ingest");
    // Unprivileged ops document contains SOP-99999 (unfiltered neighbor expansion would surface it).
    kb.ingest_text_as(
        &adm,
        &KbDocInput {
            title: "Public Ops Log".into(),
            source_path: "fixtures/public_ops.md".into(),
            text: "Standard procedure SOP-99999 verified normal.".into(),
            page: None,
            requires_review: false,
        },
        &DocAccess::new("ops", vec![], "internal").unwrap(),
    )
    .expect("public ingest");

    let hits = kb
        .search_as(&outsider(), "TAG-SEC1", 10)
        .expect("search");
    assert!(
        hits.is_empty(),
        "tier-4 neighbor expansion must not leak restricted graph neighbor SOP-99999: {hits:?}"
    );
}
