use async_trait::async_trait;
use image::GenericImageView;
use sovereign_ingest::{
    classify_drawing, filename_hints_drawing, parse_vlm_tile_json, IngestPipeline, OarOcrConfig,
    OarOcrEngine, PdfExtractor, PdfPageContent, PdfiumExtractor,
};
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
        .any(|(_, d)| d.source_path.contains("folder with spaces") && d.requires_review));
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
    assert!(!docs[0].1.text.trim().is_empty());
    assert!(!docs[1].1.text.trim().is_empty());
}
