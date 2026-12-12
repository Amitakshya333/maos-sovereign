use async_trait::async_trait;
use image::GenericImageView;
use sovereign_ingest::{
    classify_drawing, filename_hints_drawing, parse_vlm_tile_json, FileIngestStatus,
    IngestPipeline, OarOcrConfig, OarOcrEngine, PdfExtractor, PdfPageContent, PdfiumExtractor,
    WARNING_VISION_UNAVAILABLE,
};
use sovereign_kb::SqliteKbStore;
use sovereign_types::{
    KbDocInput, KbHit, KbStore, OcrEngine, OcrOutput, OcrRegion, Result, SovereignError,
    VisionClient,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sovereign_ingest_test_{label}_{}_{}",
            std::process::id(),
            seq
        ));
        std::fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[derive(Default)]
struct InMemoryKbStore {
    docs: Mutex<Vec<(String, KbDocInput)>>,
}

impl InMemoryKbStore {
    fn snapshot(&self) -> Vec<(String, KbDocInput)> {
        self.docs.lock().expect("kb lock").clone()
    }
}

impl KbStore for InMemoryKbStore {
    fn ingest_text(&self, doc: &KbDocInput) -> Result<String> {
        let mut guard = self.docs.lock().expect("kb lock");
        let id = format!("doc_{}", guard.len() + 1);
        guard.push((id.clone(), doc.clone()));
        Ok(id)
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<KbHit>> {
        let guard = self.docs.lock().expect("kb lock");
        let needle = query.to_ascii_lowercase();
        let hits = guard
            .iter()
            .filter(|(_, d)| d.text.to_ascii_lowercase().contains(&needle))
            .take(limit)
            .enumerate()
            .map(|(idx, (id, d))| KbHit {
                doc_id: id.clone(),
                chunk_id: format!("chk_{}", idx + 1),
                text: d.text.clone(),
                score: 1.0,
                source_path: d.source_path.clone(),
                page: d.page,
                requires_review: d.requires_review,
            })
            .collect();
        Ok(hits)
    }
}

struct FakeOcrEngine {
    responses: HashMap<String, OcrOutput>,
    default_output: OcrOutput,
    calls: Mutex<Vec<PathBuf>>,
}

impl FakeOcrEngine {
    fn with_default(full_text: impl Into<String>) -> Self {
        let text = full_text.into();
        Self {
            responses: HashMap::new(),
            default_output: OcrOutput {
                full_text: text.clone(),
                regions: vec![OcrRegion {
                    text,
                    confidence: 0.98,
                    bbox: [0.0, 0.0, 100.0, 20.0],
                }],
            },
            calls: Mutex::new(Vec::new()),
        }
    }

    fn with_file_override(mut self, file_name: &str, full_text: impl Into<String>) -> Self {
        let text = full_text.into();
        self.responses.insert(
            file_name.to_string(),
            OcrOutput {
                full_text: text.clone(),
                regions: vec![OcrRegion {
                    text,
                    confidence: 0.97,
                    bbox: [0.0, 0.0, 80.0, 18.0],
                }],
            },
        );
        self
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("ocr calls").len()
    }
}

impl OcrEngine for FakeOcrEngine {
    fn extract_text(&self, image_path: &Path) -> Result<OcrOutput> {
        if !image_path.is_file() {
            return Err(SovereignError::Io(format!(
                "missing image: {}",
                image_path.display()
            )));
        }
        // Mirror OarOcrEngine's real image::ImageReader decode check so corrupt PNGs fail cleanly.
        image::open(image_path).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "failed to decode image {}: {e}",
                image_path.display()
            ))
        })?;
        self.calls
            .lock()
            .expect("ocr calls")
            .push(image_path.to_path_buf());

        let key = image_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        Ok(self
            .responses
            .get(key)
            .cloned()
            .unwrap_or_else(|| self.default_output.clone()))
    }
}

#[derive(Debug, Clone)]
struct RecordedVisionCall {
    tile_name: String,
    dimensions: (u32, u32),
    prompt: String,
}

struct FakeVisionClient {
    responses: Vec<String>,
    calls: Mutex<Vec<RecordedVisionCall>>,
}

impl FakeVisionClient {
    fn new(responses: Vec<String>) -> Self {
        Self {
            responses,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn recorded_calls(&self) -> Vec<RecordedVisionCall> {
        self.calls.lock().expect("vision calls").clone()
    }
}

#[async_trait]
impl VisionClient for FakeVisionClient {
    async fn describe_image(&self, path: &Path, prompt: &str) -> Result<String> {
        let img = image::open(path).map_err(|e| {
            SovereignError::Io(format!(
                "fake vision could not open tile {}: {e}",
                path.display()
            ))
        })?;
        let dims = img.dimensions();
        let tile_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        let mut calls = self.calls.lock().expect("vision calls");
        let idx = calls.len();
        calls.push(RecordedVisionCall {
            tile_name,
            dimensions: dims,
            prompt: prompt.to_string(),
        });

        Ok(self
            .responses
            .get(idx)
            .cloned()
            .unwrap_or_else(|| r#"{"tags":[],"values":[],"notes":[]}"#.to_string()))
    }
}

struct FakePdfExtractor {
    pages: Vec<(u32, String, bool)>,
    sample_png: PathBuf,
}

impl PdfExtractor for FakePdfExtractor {
    fn extract_pages(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        if !pdf_path.is_file() {
            return Err(SovereignError::Io(format!(
                "missing pdf: {}",
                pdf_path.display()
            )));
        }
        std::fs::create_dir_all(render_dir).expect("create render dir");
        let mut out = Vec::with_capacity(self.pages.len());
        for (page_number, text, force_sparse) in &self.pages {
            let rendered_image_path =
                if *force_sparse || text.trim().chars().count() < sparse_threshold {
                    let dst = render_dir.join(format!("page_{page_number}.png"));
                    std::fs::copy(&self.sample_png, &dst).expect("copy sample png");
                    Some(dst)
                } else {
                    None
                };
            out.push(PdfPageContent {
                page_number: *page_number,
                text: text.clone(),
                rendered_image_path,
            });
        }
        Ok(out)
    }
}

#[tokio::test]
async fn ingests_text_markdown_csv_json_and_log_directly() {
    let temp = TestTempDir::new("text_formats");
    let csv_path = temp.path().join("readings.csv");
    let log_path = temp.path().join("events.log");
    std::fs::write(&csv_path, "ts,tag,rms\n2026-09-10T08:00:00Z,P-12,7.4\n").unwrap();
    std::fs::write(&log_path, "INFO P-12 bearing check completed\n").unwrap();

    let kb = InMemoryKbStore::default();
    let pipeline = IngestPipeline::new();

    for path in [
        fixture_path("maintenance_report_p12.txt"),
        fixture_path("sop_pump_p12_monitoring.md"),
        fixture_path("safety_thresholds.json"),
        csv_path,
        log_path,
    ] {
        let report = pipeline
            .ingest_file(&path, &kb)
            .await
            .expect("ingest text-like file");
        assert_eq!(report.ingested_docs, 1);
        assert_eq!(report.requires_review_count, 0);
    }

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 5);
    for (_, doc) in &docs {
        assert!(!doc.requires_review);
        assert_eq!(doc.page, None);
        assert!(!doc.text.trim().is_empty());
    }
    assert!(docs[0].1.text.contains("Centrifugal Pump P-12"));
}

#[tokio::test]
async fn ingests_non_drawing_image_via_ocr_without_vlm() {
    let ocr = Arc::new(FakeOcrEngine::with_default(
        "MAOS Pump P-12 inspection report: drive-end bearing vibration measured at 7.4 mm/s RMS during steady transfer duty at 3000 RPM, exceeding normal baseline and requiring scheduled bearing inspection.",
    ));
    let vision = Arc::new(FakeVisionClient::new(vec![]));
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new()
        .with_ocr(ocr.clone())
        .with_vision(vision.clone());

    let report = pipeline
        .ingest_file(&fixture_path("pump_p12_inspection_scan.png"), &kb)
        .await
        .expect("ingest non-drawing scan");

    assert_eq!(report.ingested_docs, 1);
    assert_eq!(report.requires_review_count, 0);
    assert_eq!(ocr.call_count(), 1);
    assert!(vision.recorded_calls().is_empty());

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 1);
    assert!(!docs[0].1.requires_review);
    assert!(docs[0].1.text.contains("7.4 mm/s RMS"));
}

#[tokio::test]
async fn pdf_sparse_page_triggers_ocr_fallback_while_rich_page_uses_text_layer() {
    let temp = TestTempDir::new("pdf_fallback");
    let pdf_path = temp.path().join("inspection_bundle.pdf");
    std::fs::copy(fixture_path("turbine_inspection_scan.pdf"), &pdf_path).unwrap();

    let rich_text = "Turbine T-07 vibration monitoring summary: baseline RMS velocity 2.1 mm/s within normal operating envelope across all bearings.";
    let fake_pdf = Arc::new(FakePdfExtractor {
        pages: vec![
            (1, rich_text.to_string(), false),
            (2, "   ".to_string(), true),
        ],
        sample_png: fixture_path("pump_p12_inspection_scan.png"),
    });
    let ocr = Arc::new(FakeOcrEngine::with_default(
        "Scanned inspection sheet for Pump P-12 shows elevated drive-end bearing temperature and minor seal weep observed during walkdown.",
    ));
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new()
        .with_pdf(fake_pdf)
        .with_ocr(ocr.clone());
    let report = pipeline
        .ingest_file(&pdf_path, &kb)
        .await
        .expect("ingest mixed pdf");

    assert_eq!(report.ingested_docs, 2);
    assert_eq!(report.requires_review_count, 0);
    assert_eq!(ocr.call_count(), 1);

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[0].1.page, Some(1));
    assert_eq!(docs[0].1.text, rich_text);
    assert!(!docs[0].1.requires_review);

    assert_eq!(docs[1].1.page, Some(2));
    assert!(docs[1].1.text.contains("minor seal weep"));
    assert!(!docs[1].1.requires_review);
}

#[tokio::test]
async fn pid_filename_triggers_2x2_tiling_json_merge_and_requires_review() {
    let pid_file = fixture_path("pid_drawing.png");
    let (full_w, full_h) = image::open(&pid_file).unwrap().dimensions();

    let ocr = Arc::new(FakeOcrEngine::with_default(""));
    let vision = Arc::new(FakeVisionClient::new(vec![
        r#"{"tags":["P-12","V-101"],"values":["3.2 bar"],"notes":["Suction header"]}"#.to_string(),
        r#"```json
{"tags":["P-12","HX-201"],"values":["145 degC","3.2 bar"],"notes":["Shell-and-tube cooler"]}
```"#
            .to_string(),
        r#"{"tags":["PT-301"],"values":["7.4 mm/s"],"notes":["Discharge pressure transmitter"]}"#
            .to_string(),
        r#"{"tags":["T-07"],"values":[],"notes":["Return line to turbine sump"]}"#.to_string(),
    ]));
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new()
        .with_ocr(ocr)
        .with_vision(vision.clone());

    let report = pipeline
        .ingest_file(&pid_file, &kb)
        .await
        .expect("ingest pid drawing");

    assert_eq!(report.ingested_docs, 1);
    assert_eq!(report.requires_review_count, 1);

    let calls = vision.recorded_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0].tile_name, "tile_q1_tl.png");
    assert_eq!(calls[1].tile_name, "tile_q2_tr.png");
    assert_eq!(calls[2].tile_name, "tile_q3_bl.png");
    assert_eq!(calls[3].tile_name, "tile_q4_br.png");
    assert_eq!(calls[0].dimensions, (full_w / 2, full_h / 2));
    assert_eq!(
        calls[3].dimensions,
        (full_w - full_w / 2, full_h - full_h / 2)
    );
    assert!(calls[0]
        .prompt
        .contains("{\"tags\":[],\"values\":[],\"notes\":[]}"));

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 1);
    let doc = &docs[0].1;
    assert!(doc.requires_review);
    assert!(doc.text.contains("Tags: P-12, V-101, HX-201, PT-301, T-07"));
    assert!(doc.text.contains("Values: 3.2 bar; 145 degC; 7.4 mm/s"));
    assert!(doc.text.contains("Shell-and-tube cooler"));
    assert!(doc.text.contains("Return line to turbine sump"));
    // Duplicate P-12 should only appear once in the Tags line.
    let tags_line = doc
        .text
        .lines()
        .find(|l| l.starts_with("Tags:"))
        .expect("tags line");
    assert_eq!(tags_line.matches("P-12").count(), 1);
}

#[tokio::test]
async fn ocr_dense_tags_with_sparse_prose_triggers_vlm_tiling_even_without_pid_filename() {
    let temp = TestTempDir::new("tag_density");
    let neutral_png = temp.path().join("plant_asset_scan_09.png");
    std::fs::copy(fixture_path("pid_drawing.png"), &neutral_png).unwrap();

    let ocr = Arc::new(FakeOcrEngine::with_default(
        "P-12   HX-201   PT-301   V-105   TI-102",
    ));
    let vision = Arc::new(FakeVisionClient::new(vec![
        r#"{"tags":["P-12"],"values":["4.5 bar"],"notes":["Q1"]}"#.to_string(),
        r#"{"tags":["HX-201"],"values":[],"notes":["Q2"]}"#.to_string(),
        r#"{"tags":["PT-301"],"values":[],"notes":["Q3"]}"#.to_string(),
        r#"{"tags":["V-105"],"values":[],"notes":["Q4"]}"#.to_string(),
    ]));
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new()
        .with_ocr(ocr)
        .with_vision(vision.clone());
    let report = pipeline
        .ingest_file(&neutral_png, &kb)
        .await
        .expect("ingest tag-dense scan");

    assert_eq!(report.requires_review_count, 1);
    assert_eq!(vision.recorded_calls().len(), 4);
    assert!(kb.snapshot()[0].1.requires_review);
}

#[tokio::test]
async fn handles_paths_with_spaces_across_text_image_and_pdf() {
    let temp = TestTempDir::new("spaces");
    let spaced_dir = temp.path().join("folder with spaces").join("unit 01");
    std::fs::create_dir_all(&spaced_dir).unwrap();

    let txt_path = spaced_dir.join("pump p12 notes.txt");
    let pid_path = spaced_dir.join("loop pid drawing.png");
    let pdf_path = spaced_dir.join("turbine scan copy.pdf");
    std::fs::copy(fixture_path("maintenance_report_p12.txt"), &txt_path).unwrap();
    std::fs::copy(fixture_path("pid_drawing.png"), &pid_path).unwrap();
    std::fs::copy(fixture_path("turbine_inspection_scan.pdf"), &pdf_path).unwrap();

    let ocr = Arc::new(
        FakeOcrEngine::with_default("Turbine T-07 scan page 1 bearing clearance check 0.14 mm")
            .with_file_override("loop pid drawing.png", "P-12 V-101 HX-201"),
    );
    let vision = Arc::new(FakeVisionClient::new(vec![
        r#"{"tags":["P-12"],"values":["10 bar"],"notes":["Spaced path tile 1"]}"#.to_string(),
        r#"{"tags":["V-101"],"values":[],"notes":["Spaced path tile 2"]}"#.to_string(),
        r#"{"tags":["HX-201"],"values":[],"notes":["Spaced path tile 3"]}"#.to_string(),
        r#"{"tags":[],"values":[],"notes":["Spaced path tile 4"]}"#.to_string(),
    ]));
    let pdf = Arc::new(FakePdfExtractor {
        pages: vec![(1, String::new(), true)],
        sample_png: fixture_path("pump_p12_inspection_scan.png"),
    });
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new()
        .with_ocr(ocr)
        .with_pdf(pdf)
        .with_vision(vision);

    let report = pipeline
        .ingest_dir(&spaced_dir, &kb)
        .await
        .expect("ingest directory with spaces");

    assert_eq!(report.ingested_docs, 3);
    assert_eq!(report.requires_review_count, 1);
    let docs = kb.snapshot();
    assert!(docs
        .iter()
        .any(|(_, d)| d.source_path == "unit 01/loop pid drawing.png" && d.requires_review));
    assert!(docs
        .iter()
        .all(|(_, d)| !d.source_path.contains(r":\Users\")));
}

#[test]
fn missing_ocr_models_and_missing_pdfium_return_unavailable() {
    let temp = TestTempDir::new("missing_assets");
    let ocr_cfg = OarOcrConfig::new(
        temp.path().join("missing_det.onnx"),
        temp.path().join("missing_rec.onnx"),
        temp.path().join("missing_dict.txt"),
    );
    let ocr_err = match OarOcrEngine::new(ocr_cfg) {
        Ok(_) => panic!("expected Unavailable when OCR models are missing"),
        Err(err) => err,
    };
    assert!(matches!(ocr_err, SovereignError::Unavailable(_)));

    let pdfium = PdfiumExtractor::new(temp.path().join("no_pdfium_here"));
    let pdf_err = pdfium
        .extract_pages(
            &fixture_path("turbine_inspection_scan.pdf"),
            50,
            temp.path(),
        )
        .expect_err("expected Unavailable when pdfium library is missing");
    assert!(matches!(pdf_err, SovereignError::Unavailable(_)));

    let direct_missing_dll = temp.path().join("missing_dir").join("pdfium.dll");
    let pdfium_direct = PdfiumExtractor::new(&direct_missing_dll);
    assert_eq!(pdfium_direct.library_path(), direct_missing_dll);
    assert!(matches!(
        pdfium_direct.check_available(),
        Err(SovereignError::Unavailable(_))
    ));
}

#[test]
fn drawing_classifier_avoids_false_positive_on_substring_and_parses_json() {
    assert!(!filename_hints_drawing(Path::new("rapid_report.png")));
    assert!(filename_hints_drawing(Path::new("pid_drawing.png")));
    assert!(filename_hints_drawing(Path::new("Unit_P&ID_01.png")));
    assert!(filename_hints_drawing(Path::new("cooling_schematic.jpg")));

    let prose = classify_drawing(
        Path::new("rapid_report.png"),
        "Pump P-12 and Turbine T-07 operated normally during the entire 24-hour shift with zero alarms, normal bearing temperature, and steady discharge pressure.",
    );
    assert!(!prose.is_drawing);

    let parsed = parse_vlm_tile_json(
        "Here is the output:\n```json\n{\"tags\":[\"P-12\"],\"values\":[\"7.4 mm/s\"],\"notes\":[\"OK\"]}\n```",
    )
    .expect("parse fenced JSON");
    assert_eq!(parsed.tags, vec!["P-12"]);
    assert_eq!(parsed.values, vec!["7.4 mm/s"]);
    assert_eq!(parsed.notes, vec!["OK"]);
}

/// Builds a PNG byte stream with a valid signature and IHDR chunk payload but zeroed
/// chunk CRCs (matching `C:\maos\demo\industrial\images\pid_drawing.png`).
fn corrupt_png_invalid_ihdr_crc() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    // IHDR length = 13
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&500u32.to_be_bytes());
    bytes.extend_from_slice(&350u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    // Corrupt CRC (0 instead of real CRC-32)
    bytes.extend_from_slice(&0u32.to_be_bytes());
    // IEND chunk with zero CRC
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(b"IEND");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes
}

struct FailingVisionClient {
    unavailable: bool,
}

#[async_trait]
impl VisionClient for FailingVisionClient {
    async fn describe_image(&self, _path: &Path, _prompt: &str) -> Result<String> {
        if self.unavailable {
            Err(SovereignError::Unavailable("VLM server offline".into()))
        } else {
            Err(SovereignError::Internal("unexpected VLM crash".into()))
        }
    }
}

#[tokio::test]
async fn ingest_dir_records_failed_corrupt_png_without_aborting_healthy_files() {
    let temp = TestTempDir::new("batch_partial_fail");
    let valid_txt = temp.path().join("zz_healthy_report.txt");
    // Name the corrupt PNG so it sorts alphabetically BEFORE the valid text file.
    let corrupt_png = temp.path().join("aa_pid_drawing.png");
    std::fs::copy(fixture_path("maintenance_report_p12.txt"), &valid_txt).unwrap();
    std::fs::write(&corrupt_png, corrupt_png_invalid_ihdr_crc()).unwrap();

    let ocr = Arc::new(FakeOcrEngine::with_default("unused"));
    let kb = InMemoryKbStore::default();
    let pipeline = IngestPipeline::new().with_ocr(ocr);

    let report = pipeline
        .ingest_dir(temp.path(), &kb)
        .await
        .expect("batch ingest should succeed when at least one file is indexed");

    assert_eq!(report.ingested_docs, 1);
    assert_eq!(report.doc_ids.len(), 1);
    assert_eq!(report.failed_files.len(), 1);
    assert_eq!(report.failed_files[0].path, corrupt_png);
    let reason = report.failed_files[0].reason.to_ascii_lowercase();
    assert!(
        reason.contains("crc") || reason.contains("decode") || reason.contains("png"),
        "expected clear PNG/CRC decode error reason, got: {}",
        report.failed_files[0].reason
    );

    assert_eq!(report.file_outcomes.len(), 2);
    assert!(matches!(
        &report.file_outcomes[0].status,
        FileIngestStatus::Failed { .. }
    ));
    assert!(matches!(
        &report.file_outcomes[1].status,
        FileIngestStatus::Ok { doc_ids } if doc_ids.len() == 1
    ));

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 1);
    assert!(docs[0].1.text.contains("Centrifugal Pump P-12"));
}

#[tokio::test]
async fn ingest_dir_fails_only_when_zero_files_indexed_and_ingest_file_stays_strict() {
    let temp = TestTempDir::new("all_fail_and_strict");
    let corrupt_png = temp.path().join("bad_pid.png");
    std::fs::write(&corrupt_png, corrupt_png_invalid_ihdr_crc()).unwrap();

    let ocr = Arc::new(FakeOcrEngine::with_default("unused"));
    let kb = InMemoryKbStore::default();
    let pipeline = IngestPipeline::new().with_ocr(ocr);

    // 1. Single-file ingest_file MUST still return Err on corrupt PNG.
    let single_err = pipeline
        .ingest_file(&corrupt_png, &kb)
        .await
        .expect_err("single-file ingest_file must stay strict");
    assert!(matches!(
        single_err,
        SovereignError::InvalidInput(_) | SovereignError::Io(_)
    ));

    // 2. Batch ingest_dir where ALL files fail (0 indexed) MUST fail.
    let batch_err = pipeline
        .ingest_dir(temp.path(), &kb)
        .await
        .expect_err("ingest_dir must fail when zero files were indexed");
    assert!(
        batch_err.to_string().contains("0 files indexed"),
        "unexpected error: {batch_err}"
    );

    // 3. Batch ingest_dir on a directory with only unsupported files MUST fail.
    let empty_temp = TestTempDir::new("only_unsupported");
    std::fs::write(empty_temp.path().join("blob.bin"), [1u8, 2, 3, 4]).unwrap();
    let empty_err = pipeline
        .ingest_dir(empty_temp.path(), &kb)
        .await
        .expect_err("ingest_dir with zero indexable files must fail");
    assert!(matches!(empty_err, SovereignError::InvalidInput(_)));
}

#[tokio::test]
async fn drawing_degrades_gracefully_when_vision_is_none_or_unavailable() {
    let pid_file = fixture_path("pid_drawing.png");
    let ocr = Arc::new(FakeOcrEngine::with_default("P-12 HX-201 PT-301"));

    // Case 1: VisionClient is None
    let kb_none = InMemoryKbStore::default();
    let pipeline_none = IngestPipeline::new().with_ocr(ocr.clone());
    let report_none = pipeline_none
        .ingest_file(&pid_file, &kb_none)
        .await
        .expect("drawing without VisionClient should degrade to OCR text");

    assert_eq!(report_none.ingested_docs, 1);
    assert_eq!(report_none.requires_review_count, 1);
    assert!(report_none.has_warning(WARNING_VISION_UNAVAILABLE));
    assert_eq!(report_none.warnings[0].code, "vision_unavailable");

    let docs_none = kb_none.snapshot();
    assert_eq!(docs_none.len(), 1);
    assert!(docs_none[0].1.requires_review);
    assert!(docs_none[0].1.text.contains("P-12 HX-201 PT-301"));
    assert!(docs_none[0].1.text.contains("vision_unavailable"));
    assert!(!docs_none[0]
        .1
        .text
        .contains("VLM P&ID / Drawing Extraction"));
    assert!(!docs_none[0].1.text.contains("VLM-verified"));

    // Case 2: VisionClient returns SovereignError::Unavailable
    let kb_unavail = InMemoryKbStore::default();
    let pipeline_unavail = IngestPipeline::new()
        .with_ocr(ocr.clone())
        .with_vision(Arc::new(FailingVisionClient { unavailable: true }));
    let report_unavail = pipeline_unavail
        .ingest_file(&pid_file, &kb_unavail)
        .await
        .expect("drawing with Unavailable VisionClient should degrade to OCR text");

    assert_eq!(report_unavail.ingested_docs, 1);
    assert_eq!(report_unavail.requires_review_count, 1);
    assert!(report_unavail.has_warning(WARNING_VISION_UNAVAILABLE));
    assert!(kb_unavail.snapshot()[0].1.requires_review);

    // Case 3: VisionClient returns non-Unavailable Internal error -> still fails strictly
    let kb_err = InMemoryKbStore::default();
    let pipeline_err = IngestPipeline::new()
        .with_ocr(ocr)
        .with_vision(Arc::new(FailingVisionClient { unavailable: false }));
    let err = pipeline_err
        .ingest_file(&pid_file, &kb_err)
        .await
        .expect_err("non-Unavailable VisionClient error must propagate");
    assert!(matches!(err, SovereignError::Internal(_)));
    assert!(kb_err.snapshot().is_empty());
}

#[tokio::test]
async fn pdf_with_failing_second_page_does_not_partially_ingest_page_one() {
    let temp = TestTempDir::new("pdf_atomic");
    let pdf_path = temp.path().join("broken_bundle.pdf");
    std::fs::copy(fixture_path("turbine_inspection_scan.pdf"), &pdf_path).unwrap();
    let corrupt_sample = temp.path().join("corrupt_page.png");
    std::fs::write(&corrupt_sample, corrupt_png_invalid_ihdr_crc()).unwrap();

    let fake_pdf = Arc::new(FakePdfExtractor {
        pages: vec![
            (
                1,
                "Rich page one text that exceeds fifty characters easily without OCR fallback."
                    .into(),
                false,
            ),
            (2, String::new(), true),
        ],
        sample_png: corrupt_sample,
    });
    let ocr = Arc::new(FakeOcrEngine::with_default("unused"));
    let kb = InMemoryKbStore::default();

    let pipeline = IngestPipeline::new().with_pdf(fake_pdf).with_ocr(ocr);
    let err = pipeline
        .ingest_file(&pdf_path, &kb)
        .await
        .expect_err("corrupt page 2 should fail whole PDF");
    assert!(matches!(err, SovereignError::InvalidInput(_)));
    assert!(
        kb.snapshot().is_empty(),
        "page 1 must not be committed when page 2 fails"
    );
}

struct RejectingPdfExtractor;

impl PdfExtractor for RejectingPdfExtractor {
    fn extract_pages(
        &self,
        pdf_path: &Path,
        _sparse_threshold: usize,
        _render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        Err(SovereignError::Io(format!(
            "failed to load PDF {}: corrupt header",
            pdf_path.display()
        )))
    }
}

#[tokio::test]
async fn ingest_dir_mixed_batch_combines_drawing_fallback_and_multi_format_failures() {
    let temp = TestTempDir::new("mixed_batch_isolation");
    let bad_pdf = temp.path().join("01_corrupt.pdf");
    let bad_png = temp.path().join("02_corrupt.png");
    let bad_txt = temp.path().join("03_non_utf8.txt");
    let valid_drawing = temp.path().join("04_pid_drawing.png");
    let valid_txt = temp.path().join("05_pump_p12.txt");

    std::fs::write(&bad_pdf, b"%PDF-1.4\n%%BROKEN").unwrap();
    std::fs::write(&bad_png, corrupt_png_invalid_ihdr_crc()).unwrap();
    std::fs::write(&bad_txt, [0xFFu8, 0xFE, 0x80, 0x81]).unwrap();
    std::fs::copy(fixture_path("pid_drawing.png"), &valid_drawing).unwrap();
    std::fs::copy(fixture_path("maintenance_report_p12.txt"), &valid_txt).unwrap();

    let ocr = Arc::new(FakeOcrEngine::with_default("P-12 HX-201 PT-301"));
    let kb = SqliteKbStore::open_in_memory().expect("open in-memory SqliteKbStore");
    let pipeline = IngestPipeline::new()
        .with_pdf(Arc::new(RejectingPdfExtractor))
        .with_ocr(ocr);

    let report = pipeline
        .ingest_dir(temp.path(), &kb)
        .await
        .expect("mixed batch with healthy docs must succeed");

    assert_eq!(report.ingested_docs, 2);
    assert_eq!(report.requires_review_count, 1);
    assert_eq!(report.failed_files.len(), 3);
    assert_eq!(report.file_outcomes.len(), 5);
    assert!(report.has_warning(WARNING_VISION_UNAVAILABLE));
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].path, valid_drawing);

    assert_eq!(kb.doc_count().unwrap(), 2);
    assert_eq!(kb.requires_review_count().unwrap(), 1);
    let hits = kb.search("P-12", 10).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits
        .iter()
        .any(|h| h.requires_review && h.text.contains("vision_unavailable")));
    assert!(hits
        .iter()
        .any(|h| !h.requires_review && h.source_path.ends_with("05_pump_p12.txt")));
}

#[tokio::test]
#[ignore = "requires local Stage 0 pdfium.dll and PP-OCRv5 ONNX assets"]
async fn stage0_real_pdfium_and_oar_ocr_integration() {
    let user_profile = std::env::var("USERPROFILE").expect("USERPROFILE set");
    let pdfium_dir = PathBuf::from(&user_profile)
        .join(r".gemini\antigravity-cli\brain\41d7717b-cecc-47c6-a77e-bad60e34e167\scratch\stage0\bin\pdfium\bin");
    let ocr_dir = PathBuf::from(&user_profile).join(r".cache\maos-models\ocr");

    let pdfium = Arc::new(PdfiumExtractor::new(&pdfium_dir));
    pdfium.check_available().expect("Stage 0 pdfium available");

    let ocr = Arc::new(
        OarOcrEngine::new(OarOcrConfig::new(
            ocr_dir.join("pp-ocrv5_mobile_det.onnx"),
            ocr_dir.join("en_pp-ocrv5_mobile_rec.onnx"),
            ocr_dir.join("ppocrv5_en_dict.txt"),
        ))
        .expect("Stage 0 oar-ocr available"),
    );

    let kb = InMemoryKbStore::default();
    let pipeline = IngestPipeline::new().with_pdf(pdfium).with_ocr(ocr);

    let pdf_report = pipeline
        .ingest_file(&fixture_path("turbine_inspection_scan.pdf"), &kb)
        .await
        .expect("real pdfium + oar-ocr on turbine_inspection_scan.pdf");
    assert_eq!(pdf_report.ingested_docs, 1);

    let img_report = pipeline
        .ingest_file(&fixture_path("pump_p12_inspection_scan.png"), &kb)
        .await
        .expect("real oar-ocr on pump_p12_inspection_scan.png");
    assert_eq!(img_report.ingested_docs, 1);

    let docs = kb.snapshot();
    assert_eq!(docs.len(), 2);
    println!("PDF OCR text: {:?}", docs[0].1.text);
    println!("PNG OCR text: {:?}", docs[1].1.text);
    assert!(!docs[0].1.text.trim().is_empty());
    assert!(!docs[1].1.text.trim().is_empty());
}

#[tokio::test]
#[ignore = "requires local Stage 0 assets and C:\\maos\\demo\\industrial"]
async fn stage0_real_full_demo_industrial_ingest_and_p12_search() {
    let demo_dir = PathBuf::from(r"C:\maos\demo\industrial");
    assert!(demo_dir.is_dir(), "missing {}", demo_dir.display());

    let user_profile = std::env::var("USERPROFILE").expect("USERPROFILE set");
    let pdfium_dir = PathBuf::from(&user_profile)
        .join(r".gemini\antigravity-cli\brain\41d7717b-cecc-47c6-a77e-bad60e34e167\scratch\stage0\bin\pdfium\bin");
    let ocr_dir = PathBuf::from(&user_profile).join(r".cache\maos-models\ocr");

    let pdfium = Arc::new(PdfiumExtractor::new(&pdfium_dir));
    pdfium.check_available().expect("Stage 0 pdfium available");
    let ocr = Arc::new(
        OarOcrEngine::new(OarOcrConfig::new(
            ocr_dir.join("pp-ocrv5_mobile_det.onnx"),
            ocr_dir.join("en_pp-ocrv5_mobile_rec.onnx"),
            ocr_dir.join("ppocrv5_en_dict.txt"),
        ))
        .expect("Stage 0 oar-ocr available"),
    );

    let kb = SqliteKbStore::open_in_memory().expect("open in-memory SqliteKbStore");
    // Deliberately leave VisionClient = None to verify graceful OCR fallback + corrupt PNG isolation.
    let pipeline = IngestPipeline::new().with_pdf(pdfium).with_ocr(ocr);
    let report = pipeline
        .ingest_dir(&demo_dir, &kb)
        .await
        .expect("ingest full C:\\maos\\demo\\industrial without VisionClient");

    println!(
        "industrial ingest: docs={}, review={}, failed={:?}, warnings={:?}",
        report.ingested_docs, report.requires_review_count, report.failed_files, report.warnings
    );

    assert_eq!(report.doc_ids.len(), report.ingested_docs);
    assert!(
        report.ingested_docs >= 26,
        "expected >=26 healthy docs from C:\\maos\\demo\\industrial, got {}",
        report.ingested_docs
    );
    assert_eq!(
        report.failed_files.len(),
        3,
        "expected the 3 zero-CRC PNGs to fail cleanly, got: {:?}",
        report.failed_files
    );
    for f in &report.failed_files {
        assert!(
            f.reason.to_ascii_lowercase().contains("crc"),
            "expected CRC error on corrupt PNG {}, got: {}",
            f.path.display(),
            f.reason
        );
    }

    let p12_hits = kb
        .search("P-12 vibration", 10)
        .expect("search P-12 vibration");
    assert!(
        !p12_hits.is_empty(),
        "expected hits for 'P-12 vibration' in C:\\maos\\demo\\industrial"
    );
    assert!(
        p12_hits
            .iter()
            .any(|h| h.source_path.contains("sop_pump_p12_monitoring.md")
                || h.source_path.contains("maintenance_report_p12.txt")),
        "unexpected hits: {p12_hits:?}"
    );
    println!(
        "P-12 vibration hits ({}): {:?}",
        p12_hits.len(),
        p12_hits
            .iter()
            .map(|h| (&h.source_path, h.page, h.score))
            .collect::<Vec<_>>()
    );

    let pdf_hits = kb.search("turbine", 200).expect("search turbine");
    let pdf_hit = pdf_hits
        .iter()
        .find(|h| h.source_path.contains("turbine_inspection_scan.pdf") && h.page == Some(1));
    println!("turbine_inspection_scan.pdf hit: {pdf_hit:?}");
    assert!(
        pdf_hit.is_some(),
        "expected hit from turbine_inspection_scan.pdf page 1 (got {} total hits)",
        pdf_hits.len()
    );

    let scan_hits = kb.search("P-12", 50).expect("search P-12");
    let png_hit = scan_hits
        .iter()
        .find(|h| h.source_path.contains("pump_p12_inspection_scan.png"));
    println!("pump_p12_inspection_scan.png hit: {png_hit:?}");
    assert!(
        png_hit.is_some(),
        "expected OCR hit from pump_p12_inspection_scan.png"
    );
}

#[tokio::test]
async fn ingest_dir_skips_junctions_symlinks_deny_roots_and_records_relative_sources() {
    let temp = TestTempDir::new("junction_escape");
    let allowed_root = temp.path().join("allowed_docs");
    let data_dir = temp.path().join("protected_data");
    std::fs::create_dir_all(&allowed_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    std::fs::write(
        allowed_root.join("pump_note.txt"),
        "Pump P-12 vibration normal under test conditions.",
    )
    .unwrap();
    std::fs::write(
        data_dir.join("secret_token_leak.txt"),
        "PRIVATE_TOKEN_MUST_NEVER_BE_INGESTED",
    )
    .unwrap();

    let link_path = allowed_root.join("escape_to_data");
    #[cfg(windows)]
    {
        let out = std::process::Command::new("cmd.exe")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_path.to_string_lossy(),
                &data_dir.to_string_lossy(),
            ])
            .output()
            .expect("create junction via mklink /J");
        assert!(
            out.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&data_dir, &link_path).expect("create symlink");
    }

    let kb = SqliteKbStore::open_in_memory().unwrap();
    let pipeline = IngestPipeline::new().with_deny_roots(vec![data_dir.clone()]);
    let report = pipeline.ingest_path(&allowed_root, &kb).await.unwrap();

    assert_eq!(report.ingested_docs, 1);
    assert!(
        report
            .skipped_files
            .iter()
            .any(|p| p.file_name().and_then(|n| n.to_str()) == Some("escape_to_data")),
        "expected symlink/junction in skipped_files: {:?}",
        report.skipped_files
    );

    let leak_hits = kb
        .search("PRIVATE_TOKEN_MUST_NEVER_BE_INGESTED", 5)
        .unwrap();
    assert!(
        leak_hits.is_empty(),
        "protected target must never be ingested via junction"
    );

    let safe_hits = kb.search("Pump P-12", 5).unwrap();
    assert_eq!(safe_hits.len(), 1);
    assert_eq!(safe_hits[0].source_path, "allowed_docs/pump_note.txt");
}

#[tokio::test]
async fn ingest_rejects_oversized_text_file_over_10_mib() {
    let dir = TestTempDir::new("oversized_text");
    let big_path = dir.path().join("oversized.txt");

    // Place a multi-byte UTF-8 character across the 10 MiB boundary to verify the byte-limit
    // error takes precedence over partial-codepoint decoding.
    const LIMIT: usize = 10 * 1024 * 1024;
    let mut payload = vec![b'x'; LIMIT - 1];
    payload.extend_from_slice("étail".as_bytes());
    std::fs::write(&big_path, payload).unwrap();

    let kb = SqliteKbStore::open_in_memory().unwrap();
    let pipeline = IngestPipeline::new();
    let err = pipeline
        .ingest_file(&big_path, &kb)
        .await
        .expect_err("text files > 10 MiB must be rejected");
    let msg = err.to_string();
    assert!(
        msg.contains("byte limit"),
        "expected size limit error message, got: {msg}"
    );
    assert!(
        !msg.to_ascii_lowercase().contains("utf-8") && !msg.contains("invalid utf-8"),
        "byte limit should trigger before UTF-8 validation: {msg}"
    );
}

#[test]
fn extract_rejects_xlsx_zip_bomb_and_huge_image_dimensions() {
    use sovereign_ingest::extract::ExtractLimits;
    use std::io::Write;

    // 1. Construct a tiny .xlsx zip containing a 40 MiB all-zero entry (> 32 MiB preflight limit).
    let mut zip_buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..40 {
            zw.write_all(&chunk).unwrap();
        }
        zw.finish().unwrap();
    }
    let pipeline = IngestPipeline::new();
    let err = pipeline
        .extract_document(&zip_buf.into_inner(), "bomb.xlsx", &ExtractLimits::default())
        .expect_err("zip bomb xlsx must be rejected before workbook allocation");
    assert!(
        err.to_string().contains("decompression limit"),
        "unexpected zip bomb error: {err}"
    );

    // 2. Construct a valid PNG header claiming 30000 x 30000 pixels (without allocating pixel buffer).
    let mut png = Vec::from([
        137, 80, 78, 71, 13, 10, 26, 10, // PNG signature
        0, 0, 0, 13, // IHDR length
        b'I', b'H', b'D', b'R', // IHDR
    ]);
    png.extend_from_slice(&30_000u32.to_be_bytes());
    png.extend_from_slice(&30_000u32.to_be_bytes());
    png.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth/color/comp/filter/interlace
    png.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC; dimension header read runs first

    let ocr = Arc::new(FakeOcrEngine::with_default("ignored"));
    let img_pipeline = IngestPipeline::new().with_ocr(ocr);
    let img_err = img_pipeline
        .extract_document(&png, "huge.png", &ExtractLimits::default())
        .expect_err("oversized image dimensions must fail preflight");
    let img_msg = img_err.to_string();
    assert!(
        img_msg.contains("safety limit") || img_msg.contains("dimensions"),
        "unexpected image cap error: {img_msg}"
    );
}
