use crate::pdf::{PdfExtractor, DEFAULT_SPARSE_TEXT_THRESHOLD};
use crate::temp::TempWorkDir;
use crate::vlm::{classify_drawing, format_vlm_kb_text, tile_and_describe_drawing};
use serde::{Deserialize, Serialize};
use sovereign_types::{KbDocInput, KbStore, OcrEngine, Result, SovereignError, VisionClient};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Machine-readable warning code emitted when a drawing/P&ID is ingested via OCR
/// fallback because no Vision LLM client was available.
pub const WARNING_VISION_UNAVAILABLE: &str = "vision_unavailable";

/// Outcome for a single attempted file inside [`IngestReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FileIngestStatus {
    Ok { doc_ids: Vec<String> },
    Failed { reason: String },
}

/// Per-file outcome record produced during ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIngestRecord {
    pub path: PathBuf,
    pub status: FileIngestStatus,
}

/// Summary of a file that failed to ingest during a batch directory run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedFile {
    pub path: PathBuf,
    pub reason: String,
}

/// Non-fatal ingestion warning (e.g. `"vision_unavailable"` OCR degradation on a drawing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestWarning {
    pub path: PathBuf,
    pub page: Option<u32>,
    pub code: String,
    pub message: String,
}

/// Summary of an ingestion run for a file or directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestReport {
    pub ingested_docs: usize,
    pub requires_review_count: usize,
    pub doc_ids: Vec<String>,
    pub skipped_files: Vec<PathBuf>,
    #[serde(default)]
    pub failed_files: Vec<FailedFile>,
    #[serde(default)]
    pub file_outcomes: Vec<FileIngestRecord>,
    #[serde(default)]
    pub warnings: Vec<IngestWarning>,
}

impl IngestReport {
    /// Returns `true` if `warnings` contains at least one warning with the given `code`.
    pub fn has_warning(&self, code: &str) -> bool {
        self.warnings.iter().any(|w| w.code == code)
    }

    fn record_doc(&mut self, doc_id: String, requires_review: bool) {
        self.ingested_docs += 1;
        if requires_review {
            self.requires_review_count += 1;
        }
        self.doc_ids.push(doc_id);
    }

    fn merge(&mut self, other: IngestReport) {
        self.ingested_docs += other.ingested_docs;
        self.requires_review_count += other.requires_review_count;
        self.doc_ids.extend(other.doc_ids);
        self.skipped_files.extend(other.skipped_files);
        self.failed_files.extend(other.failed_files);
        self.file_outcomes.extend(other.file_outcomes);
        self.warnings.extend(other.warnings);
    }
}

struct PreparedVisualDoc {
    doc: KbDocInput,
    warning: Option<IngestWarning>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Text,
    Image,
    Pdf,
    Unsupported,
}

fn classify_extension(path: &Path) -> FileKind {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FileKind::Unsupported;
    };
    match ext.to_ascii_lowercase().as_str() {
        "txt" | "md" | "csv" | "json" | "log" => FileKind::Text,
        "png" | "jpg" | "jpeg" | "tiff" | "tif" | "bmp" => FileKind::Image,
        "pdf" => FileKind::Pdf,
        _ => FileKind::Unsupported,
    }
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

/// Multi-modal ingestion pipeline routing text, images, PDFs, and P&IDs into a [`KbStore`].
pub struct IngestPipeline {
    ocr: Option<Arc<dyn OcrEngine>>,
    pdf: Option<Arc<dyn PdfExtractor>>,
    vision: Option<Arc<dyn VisionClient>>,
    sparse_pdf_threshold: usize,
}

impl Default for IngestPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl IngestPipeline {
    /// Construct an empty pipeline; attach backends with builder methods.
    pub fn new() -> Self {
        Self {
            ocr: None,
            pdf: None,
            vision: None,
            sparse_pdf_threshold: DEFAULT_SPARSE_TEXT_THRESHOLD,
        }
    }

    pub fn with_ocr(mut self, ocr: Arc<dyn OcrEngine>) -> Self {
        self.ocr = Some(ocr);
        self
    }

    pub fn with_optional_ocr(mut self, ocr: Option<Arc<dyn OcrEngine>>) -> Self {
        self.ocr = ocr;
        self
    }

    pub fn with_pdf(mut self, pdf: Arc<dyn PdfExtractor>) -> Self {
        self.pdf = Some(pdf);
        self
    }

    pub fn with_optional_pdf(mut self, pdf: Option<Arc<dyn PdfExtractor>>) -> Self {
        self.pdf = pdf;
        self
    }

    pub fn with_vision(mut self, vision: Arc<dyn VisionClient>) -> Self {
        self.vision = Some(vision);
        self
    }

    pub fn with_optional_vision(mut self, vision: Option<Arc<dyn VisionClient>>) -> Self {
        self.vision = vision;
        self
    }

    /// Override the minimum trimmed character count below which a PDF page is
    /// rasterized for OCR (defaults to `50`).
    pub fn with_sparse_pdf_threshold(mut self, threshold: usize) -> Self {
        self.sparse_pdf_threshold = threshold;
        self
    }

    /// Ingest either a single file or recursively ingest all supported files in a directory.
    pub async fn ingest_path(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if path.is_dir() {
            self.ingest_dir(path, kb).await
        } else if path.is_file() {
            self.ingest_file(path, kb).await
        } else {
            Err(SovereignError::Io(format!(
                "ingestion path does not exist: {}",
                path.display()
            )))
        }
    }

    /// Recursively ingest all supported files under `dir`.
    ///
    /// Per-file errors are recorded in [`IngestReport::failed_files`] and
    /// [`IngestReport::file_outcomes`] without aborting healthy files in the batch.
    /// Returns `Err(...)` only when zero files were indexed across the directory.
    pub async fn ingest_dir(&self, dir: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if !dir.is_dir() {
            return Err(SovereignError::Io(format!(
                "not a directory: {}",
                dir.display()
            )));
        }

        let mut stack = vec![dir.to_path_buf()];
        let mut files = Vec::new();
        while let Some(current) = stack.pop() {
            let entries = std::fs::read_dir(&current).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to read directory {}: {e}",
                    current.display()
                ))
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to read directory entry in {}: {e}",
                        current.display()
                    ))
                })?;
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    files.push(p);
                }
            }
        }
        files.sort();

        let mut report = IngestReport::default();
        let mut all_unavailable = true;
        for file_path in files {
            if classify_extension(&file_path) == FileKind::Unsupported {
                report.skipped_files.push(file_path);
                continue;
            }
            match self.ingest_file(&file_path, kb).await {
                Ok(sub) => report.merge(sub),
                Err(err) => {
                    if !matches!(err, SovereignError::Unavailable(_)) {
                        all_unavailable = false;
                    }
                    let reason = err.to_string();
                    tracing::warn!(
                        path = %file_path.display(),
                        error = %reason,
                        "failed to ingest file in batch; continuing remaining files"
                    );
                    report.failed_files.push(FailedFile {
                        path: file_path.clone(),
                        reason: reason.clone(),
                    });
                    report.file_outcomes.push(FileIngestRecord {
                        path: file_path,
                        status: FileIngestStatus::Failed { reason },
                    });
                }
            }
        }

        if report.ingested_docs == 0 {
            if let Some(first_failure) = report.failed_files.first() {
                let summary = format!(
                    "0 files indexed from {}; {} file(s) failed (first: {}: {})",
                    dir.display(),
                    report.failed_files.len(),
                    first_failure.path.display(),
                    first_failure.reason
                );
                if all_unavailable {
                    return Err(SovereignError::Unavailable(summary));
                }
                return Err(SovereignError::Io(summary));
            }
            return Err(SovereignError::InvalidInput(format!(
                "no indexable files ingested from {} (skipped {} unsupported file(s))",
                dir.display(),
                report.skipped_files.len()
            )));
        }

        Ok(report)
    }

    /// Ingest a single file according to its extension and content.
    ///
    /// Single-file errors always bubble up as `Err(...)`.
    pub async fn ingest_file(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if !path.is_file() {
            return Err(SovereignError::Io(format!(
                "file not found: {}",
                path.display()
            )));
        }

        let mut report = match classify_extension(path) {
            FileKind::Text => self.ingest_text_file(path, kb)?,
            FileKind::Image => self.ingest_image_file(path, kb).await?,
            FileKind::Pdf => self.ingest_pdf_file(path, kb).await?,
            FileKind::Unsupported => {
                return Err(SovereignError::InvalidInput(format!(
                    "unsupported file type for ingestion: {}",
                    path.display()
                )));
            }
        };

        report.file_outcomes.push(FileIngestRecord {
            path: path.to_path_buf(),
            status: FileIngestStatus::Ok {
                doc_ids: report.doc_ids.clone(),
            },
        });
        Ok(report)
    }

    fn ingest_text_file(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            SovereignError::Io(format!("failed to read UTF-8 file {}: {e}", path.display()))
        })?;

        let doc = KbDocInput {
            title: file_title(path),
            source_path: path.to_string_lossy().into_owned(),
            text,
            page: None,
            requires_review: false,
        };
        let doc_id = kb.ingest_text(&doc)?;
        let mut report = IngestReport::default();
        report.record_doc(doc_id, false);
        Ok(report)
    }

    async fn ingest_image_file(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        let prepared = self.prepare_visual_asset(path, path, None, None).await?;
        let doc_id = kb.ingest_text(&prepared.doc)?;
        let mut report = IngestReport::default();
        report.record_doc(doc_id, prepared.doc.requires_review);
        if let Some(warning) = prepared.warning {
            report.warnings.push(warning);
        }
        Ok(report)
    }

    async fn ingest_pdf_file(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        let pdf = self
            .pdf
            .as_deref()
            .ok_or_else(|| SovereignError::Unavailable("PDF extractor is not configured".into()))?;

        let render_dir = TempWorkDir::new("sovereign_pdf_pages")?;
        let pages = pdf.extract_pages(path, self.sparse_pdf_threshold, render_dir.path())?;
        let source_path = path.to_string_lossy().into_owned();
        let base_title = file_title(path);

        // Prepare all pages before writing to KB so a failed page does not half-ingest the PDF.
        let mut prepared_pages = Vec::with_capacity(pages.len());
        for page in pages {
            if let Some(rendered_png) = page.rendered_image_path.as_deref() {
                let prefix = if page.text.trim().is_empty() {
                    None
                } else {
                    Some(page.text.as_str())
                };
                let prepared = self
                    .prepare_visual_asset(path, rendered_png, Some(page.page_number), prefix)
                    .await?;
                prepared_pages.push(prepared);
            } else {
                prepared_pages.push(PreparedVisualDoc {
                    doc: KbDocInput {
                        title: format!("{base_title} (page {})", page.page_number),
                        source_path: source_path.clone(),
                        text: page.text,
                        page: Some(page.page_number),
                        requires_review: false,
                    },
                    warning: None,
                });
            }
        }

        let mut report = IngestReport::default();
        for prepared in prepared_pages {
            let requires_review = prepared.doc.requires_review;
            let doc_id = kb.ingest_text(&prepared.doc)?;
            report.record_doc(doc_id, requires_review);
            if let Some(warning) = prepared.warning {
                report.warnings.push(warning);
            }
        }

        Ok(report)
    }

    async fn prepare_visual_asset(
        &self,
        logical_source_path: &Path,
        image_path: &Path,
        page: Option<u32>,
        extra_text: Option<&str>,
    ) -> Result<PreparedVisualDoc> {
        let ocr = self
            .ocr
            .as_deref()
            .ok_or_else(|| SovereignError::Unavailable("OCR engine is not configured".into()))?;

        let ocr_out = ocr.extract_text(image_path)?;
        let classification = classify_drawing(logical_source_path, &ocr_out.full_text);

        let base_title = file_title(logical_source_path);
        let title = match page {
            Some(p) => format!("{base_title} (page {p})"),
            None => base_title,
        };
        let source_path = logical_source_path.to_string_lossy().into_owned();

        let mut warning = None;
        let (text, requires_review) = if classification.is_drawing {
            let vlm_attempt = match self.vision.as_deref() {
                Some(vision) => match tile_and_describe_drawing(image_path, vision, None).await {
                    Ok(merged) => Ok(merged),
                    Err(SovereignError::Unavailable(reason)) => Err(reason),
                    Err(err) => return Err(err),
                },
                None => Err("VisionClient is not configured".to_string()),
            };

            match vlm_attempt {
                Ok(merged) => {
                    let mut body = format_vlm_kb_text(&merged, &ocr_out.full_text);
                    if let Some(prefix) = extra_text.map(str::trim).filter(|s| !s.is_empty()) {
                        body = format!("{prefix}\n\n{body}");
                    }
                    (body, true)
                }
                Err(reason) => {
                    let message = format!(
                        "{WARNING_VISION_UNAVAILABLE}: degraded drawing {} to OCR-only text ({reason})",
                        logical_source_path.display()
                    );
                    tracing::warn!(
                        path = %logical_source_path.display(),
                        page = ?page,
                        code = WARNING_VISION_UNAVAILABLE,
                        "{message}"
                    );
                    warning = Some(IngestWarning {
                        path: logical_source_path.to_path_buf(),
                        page,
                        code: WARNING_VISION_UNAVAILABLE.to_string(),
                        message,
                    });
                    (
                        format_ocr_drawing_fallback(&ocr_out.full_text, extra_text),
                        true,
                    )
                }
            }
        } else {
            let body = combine_text_with_prefix(extra_text, &ocr_out.full_text);
            (body, false)
        };

        Ok(PreparedVisualDoc {
            doc: KbDocInput {
                title,
                source_path,
                text,
                page,
                requires_review,
            },
            warning,
        })
    }
}

fn combine_text_with_prefix(extra_text: Option<&str>, ocr_text: &str) -> String {
    match extra_text.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prefix) if !ocr_text.trim().is_empty() => format!("{prefix}\n\n{ocr_text}"),
        Some(prefix) => prefix.to_string(),
        None => ocr_text.to_string(),
    }
}

fn format_ocr_drawing_fallback(ocr_text: &str, extra_text: Option<&str>) -> String {
    let combined = combine_text_with_prefix(extra_text, ocr_text);
    let header = "[OCR fallback (vision_unavailable): drawing/P&ID not inspected by VLM; requires manual review]";
    if combined.trim().is_empty() {
        format!("{header}\nNo OCR text was extracted.")
    } else {
        format!("{header}\n\n{combined}")
    }
}
