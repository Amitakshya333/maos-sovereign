use sovereign_kb::{Embedder, SqliteKbStore};
use sovereign_types::{KbDocInput, KbStore, Result};
use std::collections::BTreeSet;
use std::sync::Arc;

struct EvalCase {
    question: &'static str,
    expected_sources: &'static [&'static str],
}

/// Deterministic concept-bag embedder used solely to verify backfilled hybrid RRF retrieval
/// alongside offline FTS5+TagGraph retrieval evaluation (no external model weights required).
struct ConceptBagEmbedder;

const CONCEPTS: &[&[&str]] = &[
    &["p-12", "centrifugal", "impeller", "cp-88412"],
    &["t-01", "turbine", "steam", "iso", "10816", "load ramp"],
    &[
        "vibration",
        "rms",
        "mm/s",
        "shake",
        "oscillation",
        "4.5",
        "7.1",
        "7.4",
    ],
    &[
        "temperature",
        "temp",
        "overheat",
        "thermal",
        "85.0",
        "95.0",
        "96.4",
        "discolored",
    ],
    &["seal", "leak", "weeping", "damp", "gland", "flush"],
    &[
        "cavitation",
        "suction",
        "strainer",
        "str-12",
        "crackling",
        "pulsation",
        "140.0",
    ],
    &["hx-201", "cooler", "fouling", "lube", "oil", "ft-201"],
    &[
        "misalignment",
        "coupling",
        "axial",
        "0.14",
        "unbalance",
        "alignment",
    ],
    &[
        "p-101a/b", "booster", "psv-401", "relief", "18.5 bar", "standby",
    ],
    &[
        "restart",
        "lockout",
        "loto",
        "isolation",
        "sign-off",
        "permit",
    ],
];

impl Embedder for ConceptBagEmbedder {
    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let lower = text.to_ascii_lowercase();
        let mut vec = vec![0.0f32; CONCEPTS.len()];
        for (idx, keywords) in CONCEPTS.iter().enumerate() {
            let hits = keywords.iter().filter(|kw| lower.contains(**kw)).count();
            vec[idx] = hits as f32;
        }
        let norm: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in &mut vec {
                *v /= norm;
            }
        } else {
            vec[0] = 1.0;
        }
        Ok(vec)
    }
}

fn ingest_industrial_eval_corpus(kb: &SqliteKbStore) {
    let docs = [
        KbDocInput {
            title: "SOP-12 Centrifugal Pump P-12 Monitoring".into(),
            source_path: "industrial/sop_pump_p12_monitoring.md".into(),
            text: concat!(
                "SOP-12 Standard Operating Procedure for Centrifugal Pump P-12 Drive-End Bearing.\n",
                "Vibration RMS warning threshold: 4.5 mm/s; critical shutdown alarm: 7.1 mm/s.\n",
                "Bearing metal temperature warning: 85.0 C; critical trip threshold: 95.0 C.\n",
                "Inspect lubrication oil level every 8-hour shift and verify suction strainer differential pressure. ",
                "Crackling acoustic noise and discharge pressure pulsation indicate suction cavitation.\n",
                "When critical vibration (> 7.1 mm/s) or bearing temperature (> 95.0 C) occurs, isolate P-12 under LOTO lockout ",
                "and prohibit restart authorization without written reliability engineer sign-off."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "SOP-21 Steam Turbine T-01 Vibration Monitoring".into(),
            source_path: "industrial/sop_turbine_vibration_monitoring.md".into(),
            text: concat!(
                "SOP-21 Steam Turbine T-01 Rotor and Thrust Bearing Monitoring per ISO 10816.\n",
                "Warning advisory level: 4.5 mm/s RMS; immediate trip isolation level: 7.1 mm/s RMS.\n",
                "Thrust bearing temperature warning is 85.0 C and emergency trip setpoint is 95.0 C.\n",
                "Persistent 1X radial amplitude indicates rotor unbalance while axial phase shift suggests shaft coupling misalignment."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "MAINT-07 Turbine T-01 Outage and Alignment Log".into(),
            source_path: "industrial/maintenance_report.txt".into(),
            text: concat!(
                "Maintenance Report MAINT-07 covering Steam Turbine T-01 inspection and lube system remediation.\n",
                "Laser alignment check measured 0.14 mm axial coupling misalignment across the turbine-generator shaft. ",
                "Heat exchanger HX-201 lube oil cooler exhibited tube-side fouling reducing oil cooling capacity.\n",
                "Accelerometer probe recalibration completed prior to scheduled alignment overhaul."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "MAINT-12 Pump P-12 Critical Excursion Report".into(),
            source_path: "industrial/maintenance_report_p12.txt".into(),
            text: concat!(
                "Maintenance Incident Report MAINT-12 for Centrifugal Pump P-12.\n",
                "Measured peak vibration 7.4 mm/s RMS (exceeded 7.1 mm/s critical limit) accompanied by bearing metal temperature 96.4 C.\n",
                "Mechanical seal exhibited active oil weeping along the gland plate; drive-end thrust sleeve was scored ",
                "and suction strainer STR-12 was 65% fouled with scale debris.\n",
                "Pump P-12 remains tagged out pending seal kit overhaul and bearing replacement."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "STD-01 Safety Thresholds Specification".into(),
            source_path: "industrial/safety_thresholds.json".into(),
            text: concat!(
                "STD-01 plant safety_thresholds configuration:\n",
                "{ \"equipment\": [\"P-12\", \"T-01\"], ",
                "\"vibration_rms_mm_s\": { \"warning\": 4.5, \"critical\": 7.1 }, ",
                "\"bearing_temperature_c\": { \"warning\": 85.0, \"critical\": 95.0 }, ",
                "\"suction_pressure_kpa_min\": 140.0, ",
                "\"seal_flush_flow_lpm_min\": 12.0 }"
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "Expected Plant Findings Summary".into(),
            source_path: "industrial/expected_findings.json".into(),
            text: concat!(
                "Expected anomaly findings summary for unit safety audit:\n",
                "Pump P-12 exceeded critical limits (7.4 mm/s RMS and 96.4 C); standby booster train P-101A/B ",
                "operating cleanly via flow transmitter FT-201 with discharge header protected by PSV-401 relief valve set at 18.5 bar. ",
                "Human engineering sign-off required before any energize or startup of P-12."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "Verified Ground Truth Baselines".into(),
            source_path: "industrial/ground_truth.json".into(),
            text: concat!(
                "Ground truth telemetry baselines: Pump P-12 24-hour rolling mean vibration 5.2 mm/s, peak 7.4 mm/s at 2026-02-14T03:15:00Z. ",
                "Steam Turbine T-01 recorded brief warning excursion 4.8 mm/s during morning load ramp. ",
                "Pressure safety valve PSV-401 annual bench pop test scheduled Q3."
            )
            .into(),
            page: Some(1),
            requires_review: false,
        },
        KbDocInput {
            title: "Pump P-12 Field Nameplate and Inspection Scan".into(),
            source_path: "industrial/pump_p12_inspection_scan.png".into(),
            text: concat!(
                "[OCR/VLM Field Inspection Sheet — REQUIRES REVIEW]\n",
                "Centrifugal Pump P-12 stamped stainless nameplate: Serial CP-88412, impeller diameter trim 215 mm, rated head 42 m.\n",
                "Handwritten technician margin note: DE bearing housing discolored from heat and mechanical seal gland damp."
            )
            .into(),
            page: Some(1),
            requires_review: true,
        },
        KbDocInput {
            title: "Turbine T-01 P&ID Loop Schematic Scan".into(),
            source_path: "industrial/turbine_inspection_scan.pdf".into(),
            text: concat!(
                "[VLM/OCR Diagram Digest — REQUIRES REVIEW]\n",
                "Steam Turbine T-01 lube oil schematic: oil pump feeds HX-201 plate cooler, monitored by FT-201 flow transmitter ",
                "and protected downstream by PSV-401 relief valve before returning to turbine bearing header."
            )
            .into(),
            page: Some(2),
            requires_review: true,
        },
    ];

    for doc in docs {
        kb.ingest_text(&doc).expect("ingest eval doc");
    }
}

fn eval_cases() -> [EvalCase; 30] {
    [
        // Exact equipment tags & numeric specs (1-10)
        EvalCase {
            question: "P-12 vibration",
            expected_sources: &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/maintenance_report_p12.txt",
            ],
        },
        EvalCase {
            question: "SOP-12 drive-end bearing critical alarm 7.1 mm/s",
            expected_sources: &["industrial/sop_pump_p12_monitoring.md"],
        },
        EvalCase {
            question: "P-101A/B standby booster train",
            expected_sources: &["industrial/expected_findings.json"],
        },
        EvalCase {
            question: "PSV-401 relief valve set pressure 18.5 bar",
            expected_sources: &[
                "industrial/expected_findings.json",
                "industrial/turbine_inspection_scan.pdf",
            ],
        },
        EvalCase {
            question: "HX-201 tube-side fouling",
            expected_sources: &["industrial/maintenance_report.txt"],
        },
        EvalCase {
            question: "Serial CP-88412 impeller trim 215 mm",
            expected_sources: &["industrial/pump_p12_inspection_scan.png"],
        },
        EvalCase {
            question: "vibration_rms_mm_s warning 4.5 critical 7.1",
            expected_sources: &["industrial/safety_thresholds.json"],
        },
        EvalCase {
            question: "bearing_temperature_c 85.0 95.0",
            expected_sources: &["industrial/safety_thresholds.json"],
        },
        EvalCase {
            question: "0.14 mm axial coupling misalignment",
            expected_sources: &["industrial/maintenance_report.txt"],
        },
        EvalCase {
            question: "suction strainer STR-12 65% fouled",
            expected_sources: &["industrial/maintenance_report_p12.txt"],
        },
        // Natural-language questions with stopwords (11-20)
        EvalCase {
            question: "What is the minimum suction pressure and seal flush flow specification?",
            expected_sources: &["industrial/safety_thresholds.json"],
        },
        EvalCase {
            question: "Why was pump P-12 taken out of service and tagged out?",
            expected_sources: &["industrial/maintenance_report_p12.txt"],
        },
        EvalCase {
            question: "How often should operators inspect lubrication oil on pump P-12?",
            expected_sources: &["industrial/sop_pump_p12_monitoring.md"],
        },
        EvalCase {
            question: "What did the turbine T-01 vibration standard say about ISO 10816 zones?",
            expected_sources: &["industrial/sop_turbine_vibration_monitoring.md"],
        },
        EvalCase {
            question: "What was the 24-hour rolling mean and peak vibration for P-12?",
            expected_sources: &["industrial/ground_truth.json"],
        },
        EvalCase {
            question: "When was the turbine T-01 warning excursion observed during load ramp?",
            expected_sources: &["industrial/ground_truth.json"],
        },
        EvalCase {
            question: "Which flow transmitter monitors the HX-201 lube oil schematic?",
            expected_sources: &[
                "industrial/turbine_inspection_scan.pdf",
                "industrial/expected_findings.json",
            ],
        },
        EvalCase {
            question: "Who must sign off before restarting or energizing pump P-12?",
            expected_sources: &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/expected_findings.json",
            ],
        },
        EvalCase {
            question: "How is shaft unbalance distinguished from axial coupling offset on T-01?",
            expected_sources: &["industrial/sop_turbine_vibration_monitoring.md"],
        },
        EvalCase {
            question: "What did the accelerometer calibration and overhaul report find?",
            expected_sources: &["industrial/maintenance_report.txt"],
        },
        // Synonym / paraphrase queries without verbatim phrasing (21-30)
        EvalCase {
            question: "Why is bearing overheating happening on P-12?",
            expected_sources: &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/maintenance_report_p12.txt",
                "industrial/safety_thresholds.json",
            ],
        },
        EvalCase {
            question: "What emergency trip ceiling applies when excessive shaking hits P-12?",
            expected_sources: &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/safety_thresholds.json",
            ],
        },
        EvalCase {
            question: "Any oil leakage or damp gland on mechanical packing?",
            expected_sources: &[
                "industrial/maintenance_report_p12.txt",
                "industrial/pump_p12_inspection_scan.png",
            ],
        },
        EvalCase {
            question: "Signs of vapor bubbles or suction starvation in centrifugal pump",
            expected_sources: &["industrial/sop_pump_p12_monitoring.md"],
        },
        EvalCase {
            question: "Heat discoloration noted on stamped P-12 nameplate sheet",
            expected_sources: &["industrial/pump_p12_inspection_scan.png"],
        },
        EvalCase {
            question: "Which safety relief device stops overpressure on P-101A/B discharge?",
            expected_sources: &[
                "industrial/expected_findings.json",
                "industrial/turbine_inspection_scan.pdf",
            ],
        },
        EvalCase {
            question: "Vibration and thermal setpoint limits across plant equipment",
            expected_sources: &[
                "industrial/safety_thresholds.json",
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/sop_turbine_vibration_monitoring.md",
            ],
        },
        EvalCase {
            question: "Unverified OCR P&ID drawing for turbine oil cooling loop",
            expected_sources: &["industrial/turbine_inspection_scan.pdf"],
        },
        EvalCase {
            question: "When is annual bench pop test due for PSV-401?",
            expected_sources: &["industrial/ground_truth.json"],
        },
        EvalCase {
            question: "Corrective repair plan after turbine lube cooler fouling",
            expected_sources: &["industrial/maintenance_report.txt"],
        },
    ]
}

fn measure_recall_at_5(kb: &SqliteKbStore, label: &str) -> f64 {
    let cases = eval_cases();
    let mut hits_at_5 = 0usize;
    let mut missed = Vec::new();

    for (idx, case) in cases.iter().enumerate() {
        let results = kb.search(case.question, 5).expect("search eval query");
        let top_sources: BTreeSet<&str> = results.iter().map(|h| h.source_path.as_str()).collect();
        let matched = case
            .expected_sources
            .iter()
            .any(|expected| top_sources.contains(*expected));
        if matched {
            hits_at_5 += 1;
        } else {
            missed.push(format!(
                "Q{} '{}' expected {:?}, got {:?}",
                idx + 1,
                case.question,
                case.expected_sources,
                top_sources
            ));
        }
    }

    let recall = hits_at_5 as f64 / cases.len() as f64;
    eprintln!(
        "[{label}] recall@5 = {hits_at_5}/{} ({:.1}%)",
        cases.len(),
        recall * 100.0
    );
    for m in &missed {
        eprintln!("  MISS: {m}");
    }
    recall
}

#[test]
fn industrial_30_question_retrieval_recall_at_5_meets_gate() {
    // 1. Offline FTS5 + TagGraph + industrial synonym cascade.
    let kb_fts = SqliteKbStore::open_in_memory().expect("open fts kb");
    ingest_industrial_eval_corpus(&kb_fts);
    let fts_recall = measure_recall_at_5(&kb_fts, "fts_cascaded");
    assert!(
        fts_recall >= 0.80,
        "fts_cascaded recall@5 ({fts_recall:.3}) below 0.80 gate"
    );

    // 2. Backfilled Hybrid RRF mode (backfill_missing_vectors + cosine vector similarity).
    let dir = std::env::temp_dir().join(format!("sovereign_kb_eval_{}", std::process::id()));
    let db_path = dir.join("eval.sqlite");
    let _ = std::fs::remove_dir_all(&dir);

    let kb_raw = SqliteKbStore::open(&db_path).expect("open file kb");
    ingest_industrial_eval_corpus(&kb_raw);
    let expected_chunks = kb_raw.chunk_count().unwrap();
    drop(kb_raw);

    let kb_hybrid = SqliteKbStore::open(&db_path)
        .expect("reopen with embedder")
        .with_embedder(Arc::new(ConceptBagEmbedder));
    let backfilled = kb_hybrid.backfill_missing_vectors(64).unwrap();
    assert_eq!(backfilled, expected_chunks);
    assert_eq!(kb_hybrid.vector_count().unwrap(), expected_chunks);

    let hybrid_recall = measure_recall_at_5(&kb_hybrid, "hybrid_backfilled");
    assert!(
        hybrid_recall >= 0.80,
        "hybrid_backfilled recall@5 ({hybrid_recall:.3}) below 0.80 gate"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn held_out_retrieval_eval_reports_unseen_query_recall_separately() {
    // Independent held-out evaluation on realistic operator questions phrased naturally
    // without tuning `SYNONYM_GROUPS` to match these phrasings; metric reported separately.
    let kb = SqliteKbStore::open_in_memory().expect("open held-out kb");
    ingest_industrial_eval_corpus(&kb);

    let held_out_cases = [
        EvalCase {
            question: "Which centrifugal unit suffered scale debris obstruction on its inlet?",
            expected_sources: &[
                "industrial/maintenance_report_p12.txt",
                "industrial/sop_pump_p12_monitoring.md",
            ],
        },
        EvalCase {
            question: "What stainless nameplate serial code belongs to P-12?",
            expected_sources: &["industrial/pump_p12_inspection_scan.png"],
        },
        EvalCase {
            question: "ISO 10816 zone guidance for rotary steam equipment",
            expected_sources: &["industrial/sop_turbine_vibration_monitoring.md"],
        },
        EvalCase {
            question: "When did the 24-hour rolling peak excursion happen on P-12?",
            expected_sources: &["industrial/ground_truth.json"],
        },
        EvalCase {
            question: "Axial laser check offset across generator coupling",
            expected_sources: &["industrial/maintenance_report.txt"],
        },
        EvalCase {
            question: "Minimum seal flush flow rate lpm_min threshold",
            expected_sources: &["industrial/safety_thresholds.json"],
        },
        EvalCase {
            question: "Redundant standby booster train operating status",
            expected_sources: &["industrial/expected_findings.json"],
        },
        EvalCase {
            question: "Tube-side exchanger fouling causing reduced oil cooling",
            expected_sources: &[
                "industrial/maintenance_report.txt",
                "industrial/turbine_inspection_scan.pdf",
            ],
        },
        EvalCase {
            question: "Q3 valve bench pop certification due date",
            expected_sources: &["industrial/ground_truth.json"],
        },
        EvalCase {
            question: "Rated discharge head meters and 215 mm impeller diameter",
            expected_sources: &["industrial/pump_p12_inspection_scan.png"],
        },
        EvalCase {
            question: "LOTO lockout requirement after high bearing temperature",
            expected_sources: &["industrial/sop_pump_p12_monitoring.md"],
        },
        EvalCase {
            question: "Diagnostic difference between 1X radial amplitude and axial phase shift",
            expected_sources: &["industrial/sop_turbine_vibration_monitoring.md"],
        },
    ];

    let mut hits = 0usize;
    for (idx, case) in held_out_cases.iter().enumerate() {
        let res = kb.search(case.question, 5).expect("held-out search");
        let top_sources: BTreeSet<&str> = res.iter().map(|h| h.source_path.as_str()).collect();
        if case
            .expected_sources
            .iter()
            .any(|e| top_sources.contains(*e))
        {
            hits += 1;
        } else {
            eprintln!(
                "[held_out_fts] MISS Q{} '{}' -> expected {:?}, got {:?}",
                idx + 1,
                case.question,
                case.expected_sources,
                top_sources
            );
        }
    }
    let recall = hits as f64 / held_out_cases.len() as f64;
    eprintln!(
        "[held_out_fts_unseen] recall@5 = {hits}/{} ({:.1}%)",
        held_out_cases.len(),
        recall * 100.0
    );
    assert!(
        recall >= 0.70,
        "held_out_fts_unseen recall@5 ({recall:.3}) dropped unexpectedly below 0.70"
    );
}

#[test]
#[ignore = "requires local C:\\maos\\demo\\industrial corpus on host"]
fn stage0_held_out_eval_against_real_demo_industrial_corpus() {
    use std::path::Path;
    let corpus_dir = Path::new(r"C:\maos\demo\industrial");
    assert!(corpus_dir.is_dir(), "missing C:\\maos\\demo\\industrial");

    let kb = SqliteKbStore::open_in_memory().expect("open kb");
    for entry in std::fs::read_dir(corpus_dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "md" | "txt" | "json" | "csv") {
            let text = std::fs::read_to_string(&path).unwrap();
            let title = path.file_name().unwrap().to_string_lossy().into_owned();
            let source_path = format!("industrial/{title}");
            kb.ingest_text(&KbDocInput {
                title,
                source_path,
                text,
                page: None,
                requires_review: false,
            })
            .unwrap();
        }
    }

    let real_held_out = [
        (
            "Pump P-12 warning vibration threshold mm/s",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/safety_thresholds.json",
            ][..],
        ),
        (
            "MR-P12-2026-0910 drive-end seal weep wiped recheck",
            &["industrial/maintenance_report_p12.txt"][..],
        ),
        (
            "Coupling guard in place and external fasteners secure",
            &["industrial/maintenance_report_p12.txt"][..],
        ),
        (
            "LOTO lockout verify against site procedure disclaimer",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/DEMO_PACK_PROVENANCE.json",
            ][..],
        ),
        (
            "T-07 vibration log baseline sensor comparison",
            &[
                "industrial/turbine_vibration_log.csv",
                "industrial/sop_turbine_vibration_monitoring.md",
                "industrial/maintenance_report.txt",
            ][..],
        ),
        (
            "Sensor export rows anomalous bearing temp values",
            &[
                "industrial/pump_p12_vibration_log.csv",
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ][..],
        ),
        (
            "Regulatory disclaimer not a certified standard",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/sop_turbine_vibration_monitoring.md",
            ][..],
        ),
        (
            "Expected anomalies count critical rows summary",
            &[
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ][..],
        ),
        (
            "Turbine maintenance report heat exchanger findings",
            &["industrial/maintenance_report.txt"][..],
        ),
        (
            "Safety thresholds warning and critical bounds JSON",
            &["industrial/safety_thresholds.json"][..],
        ),
    ];

    let mut hits = 0usize;
    for (idx, (q, expected)) in real_held_out.iter().enumerate() {
        let res = kb.search(q, 5).unwrap();
        let top: BTreeSet<&str> = res.iter().map(|h| h.source_path.as_str()).collect();
        if expected.iter().any(|e| top.contains(*e)) {
            hits += 1;
        } else {
            eprintln!(
                "[real_industrial_held_out] MISS Q{} '{q}': got {top:?}",
                idx + 1
            );
        }
    }
    let recall = hits as f64 / real_held_out.len() as f64;
    eprintln!(
        "[real_industrial_held_out] recall@5 = {hits}/{} ({:.1}%)",
        real_held_out.len(),
        recall * 100.0
    );
}

#[test]
fn onnx_embedder_fails_gracefully_when_tokenizer_or_model_missing() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sovereign_onnx_missing_{}_{nanos}",
        std::process::id(),
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_model = dir.join("model.onnx");
    std::fs::write(&fake_model, b"not-an-onnx-file").unwrap();
    let emb = sovereign_kb::OnnxMiniLmEmbedder::new(Some(fake_model), None);
    let err = emb.embed("pump vibration warning").unwrap_err();
    assert!(matches!(
        err,
        sovereign_types::SovereignError::Unavailable(_)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires local Stage 0 ONNX MiniLM weights and C:\\maos\\demo\\industrial corpus"]
fn stage0_real_onnx_minilm_hybrid_eval_against_demo_industrial_corpus() {
    let profile = std::env::var("USERPROFILE").expect("USERPROFILE set on Windows host");
    let model = std::path::PathBuf::from(&profile)
        .join(".cache\\maos-models\\embeddings\\all-MiniLM-L6-v2\\model.onnx");
    let tok = std::path::PathBuf::from(&profile)
        .join(".cache\\maos-models\\embeddings\\all-MiniLM-L6-v2\\tokenizer.json");
    assert!(
        model.is_file(),
        "missing ONNX MiniLM at {}",
        model.display()
    );
    assert!(tok.is_file(), "missing tokenizer.json at {}", tok.display());

    let embedder = Arc::new(sovereign_kb::OnnxMiniLmEmbedder::new(
        Some(model),
        Some(tok),
    ));
    let v1 = embedder
        .embed("Pump P-12 drive-end bearing vibration RMS threshold 4.5 mm/s")
        .expect("real MiniLM embedding");
    assert_eq!(v1.len(), 384, "all-MiniLM-L6-v2 must output 384 dims");
    let norm = v1.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-3,
        "MiniLM vector should be L2-normalized, got norm={norm}"
    );

    // 1. Evaluate real ONNX MiniLM hybrid search across the 30 industrial benchmark queries
    let bench_kb = SqliteKbStore::open_in_memory()
        .unwrap()
        .with_embedder(Arc::clone(&embedder) as Arc<dyn Embedder>);
    ingest_industrial_eval_corpus(&bench_kb);
    assert_eq!(
        bench_kb.vector_count().unwrap(),
        bench_kb.chunk_count().unwrap()
    );
    let bench_recall = measure_recall_at_5(&bench_kb, "real_onnx_minilm_30q");
    assert!(
        bench_recall >= 0.90,
        "real ONNX MiniLM 30Q recall@5 dropped to {:.1}%",
        bench_recall * 100.0
    );

    // 2. Evaluate real ONNX MiniLM hybrid search across real C:\maos\demo\industrial held-out queries
    let demo_dir = std::path::Path::new(r"C:\maos\demo\industrial");
    assert!(demo_dir.is_dir(), "missing C:\\maos\\demo\\industrial");
    let real_kb = SqliteKbStore::open_in_memory()
        .unwrap()
        .with_embedder(embedder);
    let mut stack = vec![demo_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "md" | "txt" | "csv" | "json") {
                continue;
            }
            let raw = std::fs::read_to_string(&p).unwrap();
            let rel = format!(
                "industrial/{}",
                p.strip_prefix(demo_dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            );
            real_kb
                .ingest_text(&KbDocInput {
                    title: p.file_name().unwrap().to_string_lossy().into_owned(),
                    source_path: rel,
                    text: raw,
                    page: None,
                    requires_review: false,
                })
                .unwrap();
        }
    }
    assert_eq!(
        real_kb.vector_count().unwrap(),
        real_kb.chunk_count().unwrap()
    );
    let held_out = [
        (
            "How fast did Pump P-12 sample telemetry record rows",
            &["industrial/pump_p12_vibration_log.csv"][..],
        ),
        (
            "Drive-end bearing metal alarm temperature limit Celsius",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/safety_thresholds.json",
            ][..],
        ),
        (
            "Oil cooler fouling outlet differential temperature finding",
            &[
                "industrial/maintenance_report.txt",
                "industrial/generated/hx201_lube_oil_cooler_log.md",
            ][..],
        ),
        (
            "Seal weep observed recheck in 1 hour maintenance note",
            &["industrial/maintenance_report_p12.txt"][..],
        ),
        (
            "T-07 vibration log baseline sensor comparison",
            &[
                "industrial/turbine_vibration_log.csv",
                "industrial/sop_turbine_vibration_monitoring.md",
                "industrial/maintenance_report.txt",
            ][..],
        ),
        (
            "Sensor export rows anomalous bearing temp values",
            &[
                "industrial/pump_p12_vibration_log.csv",
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ][..],
        ),
        (
            "Regulatory disclaimer not a certified standard",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/sop_turbine_vibration_monitoring.md",
            ][..],
        ),
        (
            "Expected anomalies count critical rows summary",
            &[
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ][..],
        ),
        (
            "Turbine maintenance report heat exchanger findings",
            &["industrial/maintenance_report.txt"][..],
        ),
        (
            "Safety thresholds warning and critical bounds JSON",
            &["industrial/safety_thresholds.json"][..],
        ),
    ];
    let mut hits = 0usize;
    for (idx, (q, expected)) in held_out.iter().enumerate() {
        let res = real_kb.search(q, 5).unwrap();
        let top: BTreeSet<&str> = res.iter().map(|h| h.source_path.as_str()).collect();
        if expected.iter().any(|e| top.contains(*e)) {
            hits += 1;
        } else {
            eprintln!(
                "[real_onnx_minilm_held_out] MISS Q{} '{q}': got {top:?}",
                idx + 1
            );
        }
    }
    eprintln!(
        "[real_onnx_minilm_held_out] recall@5 = {hits}/{} ({:.1}%)",
        held_out.len(),
        (hits as f64 / held_out.len() as f64) * 100.0
    );
}

#[test]
#[ignore = "diagnostic weight sweep on local Stage 0 ONNX MiniLM and C:\\maos\\demo\\industrial"]
fn diagnostic_fts_weight_sweep() {
    let profile = std::env::var("USERPROFILE").expect("USERPROFILE set on Windows host");
    let model = std::path::PathBuf::from(&profile)
        .join(".cache\\maos-models\\embeddings\\all-MiniLM-L6-v2\\model.onnx");
    let tok = std::path::PathBuf::from(&profile)
        .join(".cache\\maos-models\\embeddings\\all-MiniLM-L6-v2\\tokenizer.json");
    let embedder = Arc::new(sovereign_kb::OnnxMiniLmEmbedder::new(
        Some(model),
        Some(tok),
    ));
    let demo_dir = std::path::Path::new(r"C:\maos\demo\industrial");

    let ingest_corpus = |kb: &SqliteKbStore, recursive: bool| {
        let mut stack = vec![demo_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if recursive {
                        stack.push(p);
                    }
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !matches!(ext.as_str(), "md" | "txt" | "csv" | "json") {
                    continue;
                }
                let raw = std::fs::read_to_string(&p).unwrap();
                let rel = format!(
                    "industrial/{}",
                    p.strip_prefix(demo_dir)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                );
                kb.ingest_text(&KbDocInput {
                    title: p.file_name().unwrap().to_string_lossy().into_owned(),
                    source_path: rel,
                    text: raw,
                    page: None,
                    requires_review: false,
                })
                .unwrap();
            }
        }
    };

    let set_a: [(&str, &[&str]); 10] = [
        (
            "Pump P-12 warning vibration threshold mm/s",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/safety_thresholds.json",
            ],
        ),
        (
            "MR-P12-2026-0910 drive-end seal weep wiped recheck",
            &["industrial/maintenance_report_p12.txt"],
        ),
        (
            "Coupling guard in place and external fasteners secure",
            &["industrial/maintenance_report_p12.txt"],
        ),
        (
            "LOTO lockout verify against site procedure disclaimer",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/DEMO_PACK_PROVENANCE.json",
            ],
        ),
        (
            "T-07 vibration log baseline sensor comparison",
            &[
                "industrial/turbine_vibration_log.csv",
                "industrial/sop_turbine_vibration_monitoring.md",
                "industrial/maintenance_report.txt",
            ],
        ),
        (
            "Sensor export rows anomalous bearing temp values",
            &[
                "industrial/pump_p12_vibration_log.csv",
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ],
        ),
        (
            "Regulatory disclaimer not a certified standard",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/sop_turbine_vibration_monitoring.md",
            ],
        ),
        (
            "Expected anomalies count critical rows summary",
            &[
                "industrial/expected_findings.json",
                "industrial/ground_truth.json",
            ],
        ),
        (
            "Turbine maintenance report heat exchanger findings",
            &["industrial/maintenance_report.txt"],
        ),
        (
            "Safety thresholds warning and critical bounds JSON",
            &["industrial/safety_thresholds.json"],
        ),
    ];

    let set_b: [(&str, &[&str]); 10] = [
        (
            "How fast did Pump P-12 sample telemetry record rows",
            &["industrial/pump_p12_vibration_log.csv"],
        ),
        (
            "Drive-end bearing metal alarm temperature limit Celsius",
            &[
                "industrial/sop_pump_p12_monitoring.md",
                "industrial/safety_thresholds.json",
            ],
        ),
        (
            "Oil cooler fouling outlet differential temperature finding",
            &[
                "industrial/maintenance_report.txt",
                "industrial/generated/hx201_lube_oil_cooler_log.md",
            ],
        ),
        (
            "Seal weep observed recheck in 1 hour maintenance note",
            &["industrial/maintenance_report_p12.txt"],
        ),
        set_a[4],
        set_a[5],
        set_a[6],
        set_a[7],
        set_a[8],
        set_a[9],
    ];

    let run_eval = |kb: &SqliteKbStore,
                    query_vecs: &[Option<Vec<f32>>],
                    cases: &[(&str, &[&str])],
                    tag: &str| {
        let mut hits = 0usize;
        let mut misses = Vec::new();
        for (i, ((q, exp), qv)) in cases.iter().zip(query_vecs.iter()).enumerate() {
            let res = kb.search_hybrid_with_vector(q, qv.as_deref(), 5).unwrap();
            let top: BTreeSet<&str> = res.iter().map(|h| h.source_path.as_str()).collect();
            if exp.iter().any(|e| top.contains(*e)) {
                hits += 1;
            } else {
                misses.push(format!("Q{}:got={top:?}", i + 1));
            }
        }
        eprintln!("[{tag}] {hits}/{} misses={misses:?}", cases.len());
    };

    // Precompute query embeddings once per set
    let qvecs_a: Vec<Option<Vec<f32>>> = set_a
        .iter()
        .map(|(q, _)| Some(embedder.embed(q).unwrap()))
        .collect();
    let qvecs_b: Vec<Option<Vec<f32>>> = set_b
        .iter()
        .map(|(q, _)| Some(embedder.embed(q).unwrap()))
        .collect();
    let qvecs_none: Vec<Option<Vec<f32>>> = vec![None; 10];

    let cases_30 = eval_cases();
    let qvecs_30: Vec<Option<Vec<f32>>> = cases_30
        .iter()
        .map(|c| Some(embedder.embed(c.question).unwrap()))
        .collect();

    let tmp_dir = std::env::temp_dir().join(format!("kb_sweep_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // 1. 30Q real ONNX MiniLM
    let db_30 = tmp_dir.join("30q.sqlite");
    {
        let kb = SqliteKbStore::open(&db_30)
            .unwrap()
            .with_embedder(Arc::clone(&embedder) as Arc<dyn Embedder>);
        ingest_industrial_eval_corpus(&kb);
    }
    for w in [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0] {
        let kb = SqliteKbStore::open(&db_30).unwrap().with_fts_weight(w);
        let mut hits = 0usize;
        let mut misses = Vec::new();
        for (i, (c, qv)) in cases_30.iter().zip(qvecs_30.iter()).enumerate() {
            let res = kb
                .search_hybrid_with_vector(c.question, qv.as_deref(), 5)
                .unwrap();
            let top: BTreeSet<&str> = res.iter().map(|h| h.source_path.as_str()).collect();
            if c.expected_sources.iter().any(|e| top.contains(*e)) {
                hits += 1;
            } else {
                misses.push(format!("Q{}:got={top:?}", i + 1));
            }
        }
        eprintln!("[30q_onnx w={w:.1}] {hits}/30 misses={misses:?}");
    }

    // 2. Top-level (21 files) and Recursive (24 files) real industrial corpus
    for (scope, recursive) in [("top21", false), ("rec24", true)] {
        let db = tmp_dir.join(format!("{scope}.sqlite"));
        {
            let kb = SqliteKbStore::open(&db)
                .unwrap()
                .with_embedder(Arc::clone(&embedder) as Arc<dyn Embedder>);
            ingest_corpus(&kb, recursive);
            eprintln!(
                "[{scope}] docs={} chunks={} vecs={}",
                kb.doc_count().unwrap(),
                kb.chunk_count().unwrap(),
                kb.vector_count().unwrap()
            );
        }
        let kb_fts = SqliteKbStore::open(&db).unwrap();
        run_eval(
            &kb_fts,
            &qvecs_none,
            &set_a,
            &format!("{scope}_setA_fts_only"),
        );
        run_eval(
            &kb_fts,
            &qvecs_none,
            &set_b,
            &format!("{scope}_setB_fts_only"),
        );
        for w in [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0] {
            let kb_w = SqliteKbStore::open(&db).unwrap().with_fts_weight(w);
            run_eval(&kb_w, &qvecs_a, &set_a, &format!("{scope}_setA_w={w:.1}"));
            run_eval(&kb_w, &qvecs_b, &set_b, &format!("{scope}_setB_w={w:.1}"));
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
