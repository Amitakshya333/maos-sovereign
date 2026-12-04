use sovereign_agent::ring::{
    file_ext_lower, DocExtractor, DocTable, ExtractFuture, ExtractedText, RingError, TableCellValue,
};
use sovereign_ingest::{Cell, DocKind, ExtractLimits, IngestPipeline, TextSource};
use sovereign_types::{SovereignError, VisionClient};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

const INSPECTOR_MIN_OCR_CHARS: usize = 20;

/// [`DocExtractor`] backed by [`IngestPipeline::extract_document`] (`txt`, `md`, `csv`, `json`,
/// `log`, `pdf`, `docx`, `xlsx`, and images via OCR; optional VLM fallback only when `inspector`
/// sees `< 20` OCR chars).
pub struct RingExtract {
    pipeline: Arc<IngestPipeline>,
    vision: Option<Arc<dyn VisionClient>>,
}

impl RingExtract {
    pub fn new(pipeline: Arc<IngestPipeline>, vision: Option<Arc<dyn VisionClient>>) -> Self {
        Self { pipeline, vision }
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

fn convert_cell(cell: Cell) -> TableCellValue {
    match cell {
        Cell::Text(s) => TableCellValue::Text(s),
        Cell::Number(n) => TableCellValue::Number(n),
        Cell::Date(d) => TableCellValue::Date(d),
        Cell::Empty => TableCellValue::Empty,
    }
}

fn kind_label(ext: &str, kind: DocKind) -> String {
    if !ext.is_empty() {
        return ext.to_owned();
    }
    match kind {
        DocKind::Text => "txt",
        DocKind::Csv => "csv",
        DocKind::Pdf => "pdf",
        DocKind::Image => "image",
        DocKind::Docx => "docx",
        DocKind::Xlsx => "xlsx",
    }
    .to_owned()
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
            let pipeline = Arc::clone(&self.pipeline);
            let name_owned = name.to_owned();
            let raw_bytes = bytes.clone();
            let doc = tokio::task::spawn_blocking(move || {
                pipeline.extract_document(&raw_bytes, &name_owned, &ExtractLimits::default())
            })
            .await
            .map_err(|e| RingError::internal(format!("extract task join error: {e}")))?
            .map_err(|e| match e {
                SovereignError::InvalidInput(msg) => RingError::new("extract_unsupported", msg),
                other => RingError::from(other),
            })?;

            let is_img = doc.kind == DocKind::Image;
            let mut requires_review =
                is_img || doc.pages.iter().any(|p| p.source == TextSource::Ocr);
            let mut pages: Vec<String> = doc.pages.into_iter().map(|p| p.text).collect();

            // Per ARCHITECTURE A7 & RING-11 spec: only `inspector` invokes vision when OCR < 20 chars.
            if is_img && allow_vision {
                let ocr_chars: usize = pages.iter().map(|p| p.trim().chars().count()).sum();
                if ocr_chars < INSPECTOR_MIN_OCR_CHARS {
                    if let Some(vision) = self.vision.as_deref() {
                        let tmp_ext = if ext.is_empty() { "png" } else { ext.as_str() };
                        let tmp_path = std::env::temp_dir()
                            .join(format!("ring_ext_{}.{tmp_ext}", Uuid::new_v4()));
                        std::fs::write(&tmp_path, &bytes).map_err(|e| {
                            RingError::io(format!("failed buffering image '{name}': {e}"))
                        })?;
                        let _guard = TempDocGuard {
                            path: tmp_path.clone(),
                        };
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

            let tables = doc
                .tables
                .into_iter()
                .map(|t| DocTable {
                    name: t.name,
                    header: t.header,
                    rows: t
                        .rows
                        .into_iter()
                        .map(|r| r.into_iter().map(convert_cell).collect())
                        .collect(),
                    page: t.page,
                })
                .collect();

            Ok(ExtractedText {
                pages,
                kind: kind_label(&ext, doc.kind),
                truncated: doc.truncated,
                requires_review,
                tables,
            })
        })
    }
}
