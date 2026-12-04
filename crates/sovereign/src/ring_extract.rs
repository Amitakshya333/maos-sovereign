use sovereign_agent::ring::{
    extract_plain_text_bytes, file_ext_lower, is_plain_text_ext, DocExtractor, ExtractFuture,
    ExtractedText, RingError,
};
use sovereign_ingest::IngestPipeline;
use sovereign_types::{
    KbDocInput, KbHit, KbStore, Result as SovResult, SovereignError, VisionClient,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "bmp"];
const INSPECTOR_MIN_OCR_CHARS: usize = 20;

/// [`DocExtractor`] backed by the existing [`IngestPipeline`] (`txt`, `md`, `csv`, `json`, `log`,
/// `pdf`, and images via OCR; optional VLM fallback only when `inspector` sees `< 20` OCR chars).
/// `.docx` and `.xlsx` return `extract_unsupported` until RING-16.
pub struct RingExtract {
    pipeline: Arc<IngestPipeline>,
    vision: Option<Arc<dyn VisionClient>>,
}

impl RingExtract {
    pub fn new(pipeline: Arc<IngestPipeline>, vision: Option<Arc<dyn VisionClient>>) -> Self {
        Self { pipeline, vision }
    }
}

struct CaptureKb {
    docs: Mutex<Vec<KbDocInput>>,
}

impl CaptureKb {
    fn new() -> Self {
        Self {
            docs: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<KbDocInput> {
        self.docs
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

impl KbStore for CaptureKb {
    fn ingest_text(&self, doc: &KbDocInput) -> SovResult<String> {
        let mut g = self
            .docs
            .lock()
            .map_err(|_| SovereignError::Internal("capture kb poisoned".into()))?;
        g.push(doc.clone());
        Ok(format!("cap_{}", g.len()))
    }

    fn search(&self, _query: &str, _limit: usize) -> SovResult<Vec<KbHit>> {
        Ok(Vec::new())
    }
}

struct TempDocGuard {
    path: PathBuf,
}

impl Drop for TempDocGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl DocExtractor for RingExtract {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        self.extract_for_agent(bytes, name, false)
    }

    fn extract_for_agent<'a>(
        &'a self,
        bytes: Vec<u8>,
        name: &'a str,
        allow_vision: bool,
    ) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            let ext = file_ext_lower(name);
            if is_plain_text_ext(&ext) {
                return extract_plain_text_bytes(&bytes, &ext);
            }

            let is_pdf = ext == "pdf";
            let is_img = IMAGE_EXTENSIONS.contains(&ext.as_str());
            if !is_pdf && !is_img {
                return Err(RingError::new(
                    "extract_unsupported",
                    format!(
                        "unsupported document type '.{}'",
                        if ext.is_empty() { "unknown" } else { &ext }
                    ),
                ));
            }

            let tmp_path = std::env::temp_dir().join(format!("ring_ext_{}.{ext}", Uuid::new_v4()));
            std::fs::write(&tmp_path, &bytes)
                .map_err(|e| RingError::io(format!("failed buffering document '{name}': {e}")))?;
            let _guard = TempDocGuard {
                path: tmp_path.clone(),
            };

            let kb = CaptureKb::new();
            self.pipeline
                .ingest_file(&tmp_path, &kb)
                .await
                .map_err(|e| match e {
                    SovereignError::InvalidInput(msg) => RingError::new("extract_unsupported", msg),
                    other => RingError::from(other),
                })?;

            let docs = kb.take();
            let mut pages: Vec<String> = docs.iter().map(|d| d.text.clone()).collect();
            let mut requires_review = is_img || docs.iter().any(|d| d.requires_review);

            // Per ARCHITECTURE A7 & RING-11 spec: only `inspector` invokes vision, and only when OCR < 20 chars.
            if is_img && allow_vision {
                let ocr_chars: usize = pages.iter().map(|p| p.trim().chars().count()).sum();
                if ocr_chars < INSPECTOR_MIN_OCR_CHARS {
                    if let Some(vision) = self.vision.as_deref() {
                        if let Ok(desc) = vision
                            .describe_image(
                                &tmp_path,
                                "Transcribe all visible text, equipment labels, values, and defects concisely.",
                            )
                            .await
                        {
                            let trimmed = desc.trim();
                            if !trimmed.is_empty() {
                                if pages.is_empty() {
                                    pages.push(trimmed.to_owned());
                                } else {
                                    pages[0] = format!("{}\n\n[Vision]\n{trimmed}", pages[0].trim());
                                }
                                requires_review = true;
                            }
                        }
                    }
                }
            }

            if pages.is_empty() {
                pages.push(String::new());
            }

            Ok(ExtractedText {
                pages,
                kind: ext,
                truncated: false,
                requires_review,
            })
        })
    }
}
