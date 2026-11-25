use sovereign_kb::{
    sanitize_fts5_query, Embedder, OnnxMiniLmEmbedder, SqliteKbStore, DEFAULT_FTS_WEIGHT, RRF_K,
};
use sovereign_types::{KbDocInput, KbStore, Result, SovereignError};
use std::sync::Arc;

struct StaticTestEmbedder {
    dim: usize,
}

impl Embedder for StaticTestEmbedder {
    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let mut vec = vec![0.0f32; self.dim];
        if text.contains("cavitation") {
            vec[0] = 1.0;
        } else if text.contains("bearing") {
            vec[1] = 1.0;
        } else {
            vec[self.dim - 1] = 1.0;
        }
        Ok(vec)
    }
}

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn store_is_send_sync_and_preserves_stub_version() {
    assert_send_sync::<SqliteKbStore>();
    assert!(!sovereign_kb::kb_stub_version().is_empty());
}

#[test]
fn default_onnx_embedder_returns_unavailable_and_falls_back_to_fts5() {
    let embedder = OnnxMiniLmEmbedder::default();
    let err = embedder.embed("Pump P-12 bearing check").unwrap_err();
    assert!(matches!(err, SovereignError::Unavailable(_)));

    let kb = SqliteKbStore::open_in_memory().expect("open in-memory kb");
    let doc_id = kb
        .ingest_text(&KbDocInput {
            title: "SOP-01 Pump P-12".into(),
            source_path: "docs/sop_01.md".into(),
            text: "Pump P-12 bearing clearance must remain <= 0.050 mm.".into(),
            page: Some(2),
            requires_review: false,
        })
        .expect("ingest should fall back cleanly when embedder is unavailable");

    let hits = kb.search("P-12", 5).expect("fts5 fallback search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].doc_id, doc_id);
    assert_eq!(hits[0].page, Some(2));
    assert!(!hits[0].requires_review);
}

#[test]
fn hyphen_and_slash_tag_queries_and_adversarial_syntax_never_fail() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    kb.ingest_text(&KbDocInput {
        title: "P-12 Inspection".into(),
        source_path: "reports/p12.txt".into(),
        text: "Pump P-12 operates alongside HX-201 cooling loop.".into(),
        page: Some(1),
        requires_review: false,
    })
    .unwrap();
    kb.ingest_text(&KbDocInput {
        title: "Standby Booster".into(),
        source_path: "reports/p101ab.txt".into(),
        text: "Booster assembly P-101A/B feeds FT-201 flow transmitter and PSV-401 relief valve."
            .into(),
        page: Some(4),
        requires_review: true,
    })
    .unwrap();

    let p12_hits = kb.search("P-12", 5).unwrap();
    assert_eq!(p12_hits.len(), 1);
    assert!(p12_hits[0].text.contains("P-12"));

    let slash_hits = kb.search("P-101A/B", 5).unwrap();
    assert_eq!(slash_hits.len(), 1);
    assert!(slash_hits[0].text.contains("P-101A/B"));
    assert_eq!(slash_hits[0].page, Some(4));
    assert!(slash_hits[0].requires_review);

    // Adversarial FTS5 syntax inputs must never return SQLite syntax errors.
    for nasty in [
        "",
        "   ",
        "--- *** () \"\" ::: ^^^ +++",
        "(P-12)? OR \"unclosed",
        "AND OR NOT NEAR",
        "P-101A/B*",
        "\"P-12\" AND (HX-201 OR",
    ] {
        let res = kb.search(nasty, 5);
        assert!(res.is_ok(), "query {nasty:?} failed: {res:?}");
    }
    assert_eq!(sanitize_fts5_query("P-12").as_deref(), Some("\"P-12\""));
    assert_eq!(
        sanitize_fts5_query("P-101A/B").as_deref(),
        Some("\"P-101A/B\"")
    );
}

#[test]
fn chunk_overlap_and_page_requires_review_preservation() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");

    // Build > 1,500 chars with a distinctive bridge phrase inside the ~120-char overlap window.
    let prefix = "Alpha section baseline operational notes. ".repeat(18); // ~756 chars
    let bridge = "CRITICAL-BRIDGE-991 seal flush temperature 68C ";
    let suffix = "Omega section downstream inspection checklist. ".repeat(18); // ~846 chars
    let body = format!("{prefix}{bridge}{suffix}");
    assert!(body.chars().count() > 1500);

    let doc_id = kb
        .ingest_text(&KbDocInput {
            title: "Drawing Notes".into(),
            source_path: "pid/sheet_07.pdf".into(),
            text: body,
            page: Some(7),
            requires_review: true,
        })
        .unwrap();

    let chunk_ids = kb.get_chunk_ids_for_doc(&doc_id).unwrap();
    assert!(
        chunk_ids.len() >= 2,
        "expected multiple chunks, got {}",
        chunk_ids.len()
    );

    let bridge_hits = kb.search("CRITICAL-BRIDGE-991", 10).unwrap();
    assert!(
        bridge_hits.len() >= 2,
        "expected bridge phrase in >=2 overlapping chunks, got {}",
        bridge_hits.len()
    );
    for hit in &bridge_hits {
        assert_eq!(hit.doc_id, doc_id);
        assert_eq!(hit.page, Some(7));
        assert!(hit.requires_review);
    }
}

#[test]
fn hybrid_rrf_orders_combined_fts_and_synthetic_vectors_highest() {
    let kb = SqliteKbStore::open_in_memory()
        .expect("open kb")
        .with_fts_weight(1.0);

    // Chunk A: matches both FTS ("P-101") and vector ([1, 0, 0]) -> highest RRF score!
    let doc_a = kb
        .ingest_text(&KbDocInput {
            title: "Doc A".into(),
            source_path: "a.txt".into(),
            text: "Pump P-101 shows early cavitation symptoms.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();

    // Chunk B: matches FTS ("P-101") strongly (term repeated), orthogonal vector ([0, 1, 0]).
    let doc_b = kb
        .ingest_text(&KbDocInput {
            title: "Doc B".into(),
            source_path: "b.txt".into(),
            text: "Pump P-101 P-101 P-101 routine lubrication log.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();

    // Chunk C: does NOT contain "P-101" (misses FTS), moderate vector ([0.7, 0.7, 0]).
    let doc_c = kb
        .ingest_text(&KbDocInput {
            title: "Doc C".into(),
            source_path: "c.txt".into(),
            text: "Suction strainer differential pressure alert.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();

    let chunk_a = kb.get_chunk_ids_for_doc(&doc_a).unwrap().pop().unwrap();
    let chunk_b = kb.get_chunk_ids_for_doc(&doc_b).unwrap().pop().unwrap();
    let chunk_c = kb.get_chunk_ids_for_doc(&doc_c).unwrap().pop().unwrap();

    kb.store_chunk_vector(&chunk_a, &[1.0, 0.0, 0.0]).unwrap();
    kb.store_chunk_vector(&chunk_b, &[0.0, 1.0, 0.0]).unwrap();
    kb.store_chunk_vector(&chunk_c, &[0.7, 0.7, 0.0]).unwrap();

    // FTS rank for "P-101": Doc B (rank 1) > Doc A (rank 2); Doc C absent.
    // Vector rank for [1, 0, 0]: Doc A (rank 1) > Doc C (rank 2) > Doc B (rank 3).
    // RRF (k=60):
    //   Doc A = 1/62 + 1/61 = 0.03252... (FIRST!)
    //   Doc B = 1/61 + 1/63 = 0.03226... (SECOND)
    //   Doc C = 0    + 1/62 = 0.01612... (THIRD)
    let hits = kb
        .search_hybrid_with_vector("P-101", Some(&[1.0, 0.0, 0.0]), 5)
        .unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].doc_id, doc_a);
    assert_eq!(hits[1].doc_id, doc_b);
    assert_eq!(hits[2].doc_id, doc_c);
    assert!(hits[0].score > hits[1].score);
    assert!(hits[1].score > hits[2].score);

    // Also verify KbStore::search uses a custom Embedder when provided.
    let kb_with_emb = SqliteKbStore::open_in_memory()
        .unwrap()
        .with_embedder(Arc::new(StaticTestEmbedder { dim: 4 }));
    kb_with_emb
        .ingest_text(&KbDocInput {
            title: "Cavitation".into(),
            source_path: "cav.txt".into(),
            text: "Pump P-101 cavitation observed.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();
    let emb_hits = kb_with_emb.search("cavitation", 5).unwrap();
    assert_eq!(emb_hits.len(), 1);
    assert!((emb_hits[0].score - ((DEFAULT_FTS_WEIGHT + 1.0) / (RRF_K + 1.0))).abs() < 1e-9);
}

#[test]
fn weighted_rrf_fts_weight_changes_ranking_and_validates_inputs() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    assert!((kb.fts_weight() - DEFAULT_FTS_WEIGHT).abs() < 1e-12);

    // Invalid weights fall back to DEFAULT_FTS_WEIGHT.
    let kb_neg = SqliteKbStore::open_in_memory()
        .expect("open kb")
        .with_fts_weight(-2.0);
    assert!((kb_neg.fts_weight() - DEFAULT_FTS_WEIGHT).abs() < 1e-12);
    let kb_nan = SqliteKbStore::open_in_memory()
        .expect("open kb")
        .with_fts_weight(f64::NAN);
    assert!((kb_nan.fts_weight() - DEFAULT_FTS_WEIGHT).abs() < 1e-12);

    let doc_a = kb
        .ingest_text(&KbDocInput {
            title: "Doc A".into(),
            source_path: "a.txt".into(),
            text: "Pump P-101 shows early cavitation symptoms.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();
    let doc_b = kb
        .ingest_text(&KbDocInput {
            title: "Doc B".into(),
            source_path: "b.txt".into(),
            text: "Pump P-101 P-101 P-101 routine lubrication log.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();
    let doc_c = kb
        .ingest_text(&KbDocInput {
            title: "Doc C".into(),
            source_path: "c.txt".into(),
            text: "Suction strainer differential pressure alert.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();

    let chunk_a = kb.get_chunk_ids_for_doc(&doc_a).unwrap().pop().unwrap();
    let chunk_b = kb.get_chunk_ids_for_doc(&doc_b).unwrap().pop().unwrap();
    let chunk_c = kb.get_chunk_ids_for_doc(&doc_c).unwrap().pop().unwrap();
    kb.store_chunk_vector(&chunk_a, &[1.0, 0.0, 0.0]).unwrap();
    kb.store_chunk_vector(&chunk_b, &[0.0, 1.0, 0.0]).unwrap();
    kb.store_chunk_vector(&chunk_c, &[0.7, 0.7, 0.0]).unwrap();

    // Equal weight (1.0): Doc A (1/62 + 1/61) > Doc B (1/61 + 1/63) > Doc C (1/62).
    let kb_equal = kb.with_fts_weight(1.0);
    let equal_hits = kb_equal
        .search_hybrid_with_vector("P-101", Some(&[1.0, 0.0, 0.0]), 5)
        .unwrap();
    assert_eq!(equal_hits[0].doc_id, doc_a);
    assert_eq!(equal_hits[1].doc_id, doc_b);
    assert_eq!(equal_hits[2].doc_id, doc_c);

    // Higher FTS weight (2.5): FTS rank-1 Doc B (2.5/61 + 1/63) overtakes Doc A (2.5/62 + 1/61).
    let kb_fts_heavy = kb_equal.with_fts_weight(2.5);
    let heavy_hits = kb_fts_heavy
        .search_hybrid_with_vector("P-101", Some(&[1.0, 0.0, 0.0]), 5)
        .unwrap();
    assert_eq!(heavy_hits[0].doc_id, doc_b);
    assert_eq!(heavy_hits[1].doc_id, doc_a);
    assert_eq!(heavy_hits[2].doc_id, doc_c);

    // Zero FTS weight (0.0): pure vector cosine ranking Doc A > Doc C > Doc B.
    let kb_vec_only = kb_fts_heavy.with_fts_weight(0.0);
    let vec_hits = kb_vec_only
        .search_hybrid_with_vector("P-101", Some(&[1.0, 0.0, 0.0]), 5)
        .unwrap();
    assert_eq!(vec_hits[0].doc_id, doc_a);
    assert_eq!(vec_hits[1].doc_id, doc_c);
    assert_eq!(vec_hits[2].doc_id, doc_b);
}

#[test]
fn graph_populates_entities_edges_and_neighbors_for_p101() {
    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    let doc_id = kb
        .ingest_text(&KbDocInput {
            title: "SOP-01 Cooling Loop".into(),
            source_path: "sops/sop_01.md".into(),
            text: "Pump P-101 feeds HX-201 heat exchanger via FT-201 flow transmitter, protected by PSV-401 and standby P-101A/B."
                .into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();

    assert_eq!(kb.get_entity("SOP-01").unwrap().unwrap().kind, "doc");
    assert_eq!(kb.get_entity("P-101").unwrap().unwrap().kind, "equipment");
    assert_eq!(
        kb.get_entity("P-101A/B").unwrap().unwrap().kind,
        "equipment"
    );

    let edges = kb.graph_neighbors("P-101").unwrap();
    let co_occurs_peers: Vec<&str> = edges
        .iter()
        .filter(|e| e.rel == "CO_OCCURS")
        .map(|e| e.peer("P-101"))
        .collect();
    assert!(co_occurs_peers.contains(&"HX-201"));
    assert!(co_occurs_peers.contains(&"FT-201"));
    assert!(co_occurs_peers.contains(&"PSV-401"));
    assert!(co_occurs_peers.contains(&"P-101A/B"));

    assert!(edges
        .iter()
        .any(|e| e.rel == "MENTIONS" && e.src_tag == "SOP-01" && e.dst_tag == "P-101"));
    assert!(edges
        .iter()
        .any(|e| e.rel == "MENTIONS" && e.src_tag == doc_id && e.dst_tag == "P-101"));

    // Case-insensitive lookup works identically.
    assert_eq!(kb.graph_neighbors("p-101").unwrap(), edges);
}

#[test]
fn persistent_db_at_path_with_spaces_round_trips_and_is_idempotent() {
    let dir = std::env::temp_dir().join(format!("sovereign kb test {}", std::process::id()));
    let db_path = dir.join("kb store.sqlite");
    let _ = std::fs::remove_dir_all(&dir);

    let doc = KbDocInput {
        title: "MAINT-09".into(),
        source_path: "logs/maint 09.txt".into(),
        text: "Checked P-12 and HX-201 alignment.".into(),
        page: Some(3),
        requires_review: false,
    };

    let doc_id = {
        let kb = SqliteKbStore::open(&db_path).expect("open file-backed kb");
        let id1 = kb.ingest_text(&doc).unwrap();
        let id2 = kb.ingest_text(&doc).unwrap();
        assert_eq!(id1, id2);
        id1
    };

    let reopened = SqliteKbStore::open(&db_path).expect("reopen file-backed kb");
    let hits = reopened.search("P-12", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].doc_id, doc_id);
    assert_eq!(hits[0].page, Some(3));
    assert_eq!(reopened.doc_count().unwrap(), 1);
    assert_eq!(reopened.requires_review_count().unwrap(), 0);

    // Also test PathBuf ownership (`impl AsRef<Path>`) and "P-12 vibration" query.
    let reopened_owned = SqliteKbStore::open(db_path.clone()).expect("open with owned PathBuf");
    reopened_owned
        .ingest_text(&KbDocInput {
            title: "SOP P-12".into(),
            source_path: "sop_pump_p12_monitoring.md".into(),
            text: "Centrifugal Pump P-12 Drive-End Bearing vibration_rms_mm_s threshold 7.1 mm/s."
                .into(),
            page: None,
            requires_review: true,
        })
        .unwrap();
    assert_eq!(reopened_owned.doc_count().unwrap(), 2);
    assert_eq!(reopened_owned.requires_review_count().unwrap(), 1);

    let vib_hits = reopened_owned.search("P-12 vibration", 5).unwrap();
    assert_eq!(vib_hits.len(), 1);
    assert_eq!(vib_hits[0].source_path, "sop_pump_p12_monitoring.md");
    assert!(vib_hits[0].requires_review);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_kb_search_returns_empty_and_concurrent_open_waits_for_write_lock() {
    let dir = std::env::temp_dir().join(format!("sovereign_kb_busy_{}", std::process::id()));
    let db_path = dir.join("busy.sqlite");
    let _ = std::fs::remove_dir_all(&dir);

    let kb = SqliteKbStore::open(&db_path).expect("create kb");
    assert!(kb.search("P-12 vibration", 10).unwrap().is_empty());

    // Hold a brief SQLite IMMEDIATE write transaction from another connection while
    // SqliteKbStore::open + search runs concurrently; busy_timeout(5s) should wait cleanly.
    let db_path_clone = db_path.clone();
    let locker = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path_clone).expect("open locker conn");
        conn.execute_batch("BEGIN IMMEDIATE;").expect("begin lock");
        std::thread::sleep(std::time::Duration::from_millis(150));
        conn.execute_batch("COMMIT;").expect("commit lock");
    });

    std::thread::sleep(std::time::Duration::from_millis(25));
    let reader = SqliteKbStore::open(&db_path).expect("open must wait on busy_timeout during WAL");
    assert!(reader.search("P-12", 5).unwrap().is_empty());
    locker.join().expect("locker join");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backfill_missing_vectors_populates_chunks_and_enables_hybrid_search() {
    let dir = std::env::temp_dir().join(format!("sovereign_kb_backfill_{}", std::process::id()));
    let db_path = dir.join("kb.sqlite");
    let _ = std::fs::remove_dir_all(&dir);

    // Phase 1: ingest without embedder (FTS5 only); verify vector_count == 0 and backfill is a safe no-op.
    {
        let kb = SqliteKbStore::open(&db_path).expect("open kb without embedder");
        kb.ingest_text(&KbDocInput {
            title: "Pump Inspection".into(),
            source_path: "reports/cav_check.txt".into(),
            text: "Observed mild cavitation near impeller inlet vane.".into(),
            page: Some(1),
            requires_review: false,
        })
        .unwrap();
        kb.ingest_text(&KbDocInput {
            title: "Bearing Inspection".into(),
            source_path: "reports/bearing_check.txt".into(),
            text: "Drive-end bearing oil film temperature steady at 72 C.".into(),
            page: Some(2),
            requires_review: false,
        })
        .unwrap();

        assert_eq!(kb.chunk_count().unwrap(), 2);
        assert_eq!(kb.vector_count().unwrap(), 0);
        assert_eq!(kb.backfill_missing_vectors(10).unwrap(), 0);
        assert_eq!(kb.vector_count().unwrap(), 0);
    }

    // Phase 2: attach embedder and backfill in incremental batches of 1.
    let kb_emb = SqliteKbStore::open(&db_path)
        .expect("reopen kb with embedder")
        .with_embedder(Arc::new(StaticTestEmbedder { dim: 4 }));
    assert_eq!(kb_emb.backfill_missing_vectors(1).unwrap(), 1);
    assert_eq!(kb_emb.vector_count().unwrap(), 1);
    assert_eq!(kb_emb.backfill_missing_vectors(10).unwrap(), 1);
    assert_eq!(kb_emb.vector_count().unwrap(), 2);
    assert_eq!(kb_emb.backfill_missing_vectors(10).unwrap(), 0);

    // Hybrid search combines FTS5 + backfilled cosine vector -> RRF score (DEFAULT_FTS_WEIGHT + 1)/61.
    let hits = kb_emb.search("cavitation", 5).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].source_path, "reports/cav_check.txt");
    assert!((hits[0].score - ((DEFAULT_FTS_WEIGHT + 1.0) / (RRF_K + 1.0))).abs() < 1e-9);

    let _ = std::fs::remove_dir_all(&dir);
}
