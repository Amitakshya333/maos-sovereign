use crate::pdf::{PdfExtractor, DEFAULT_SPARSE_TEXT_THRESHOLD};
use crate::temp::TempWorkDir;
use crate::vlm::{classify_drawing, format_vlm_kb_text, tile_and_describe_drawing};
use sovereign_types::{KbDocInput, KbStore, OcrEngine, Result, SovereignError, VisionClient};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Summary of an ingestion run for a file or directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestReport {
    pub ingested_docs: usize,
    pub requires_review_count: usize,
    pub doc_ids: Vec<String>,
    pub skipped_files: Vec<PathBuf>,
}

impl IngestReport {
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
    }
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

    pub fn with_pdf(mut self, pdf: Arc<dyn PdfExtractor>) -> Self {
        self.pdf = Some(pdf);
        self
    }

    pub fn with_vision(mut self, vision: Arc<dyn VisionClient>) -> Self {
        self.vision = Some(vision);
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
        for file_path in files {
            if classify_extension(&file_path) == FileKind::Unsupported {
                report.skipped_files.push(file_path);
                continue;
            }
            let sub = self.ingest_file(&file_path, kb).await?;
            report.merge(sub);
        }
        Ok(report)
    }

    /// Ingest a single file according to its extension and content.
    pub async fn ingest_file(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if !path.is_file() {
            return Err(SovereignError::Io(format!(
                "file not found: {}",
                path.display()
            )));
        }

        match classify_extension(path) {
            FileKind::Text => self.ingest_text_file(path, kb),
            FileKind::Image => self.ingest_image_file(path, kb).await,
            FileKind::Pdf => self.ingest_pdf_file(path, kb).await,
            FileKind::Unsupported => Err(SovereignError::InvalidInput(format!(
                "unsupported file type for ingestion: {}",
                path.display()
            ))),
        }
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
        self.ingest_visual_asset(path, path, None, None, kb).await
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

        let mut report = IngestReport::default();
        for page in pages {
            if let Some(rendered_png) = page.rendered_image_path.as_deref() {
                let prefix = if page.text.trim().is_empty() {
                    None
                } else {
                    Some(page.text.as_str())
                };
                let page_report = self
                    .ingest_visual_asset(path, rendered_png, Some(page.page_number), prefix, kb)
                    .await?;
                report.merge(page_report);
            } else {
                let doc = KbDocInput {
                    title: format!("{base_title} (page {})", page.page_number),
                    source_path: source_path.clone(),
                    text: page.text,
                    page: Some(page.page_number),
                    requires_review: false,
                };
                let doc_id = kb.ingest_text(&doc)?;
                report.record_doc(doc_id, false);
            }
        }

        Ok(report)
    }

    async fn ingest_visual_asset(
        &self,
        logical_source_path: &Path,
        image_path: &Path,
        page: Option<u32>,
        extra_text: Option<&str>,
        kb: &dyn KbStore,
    ) -> Result<IngestReport> {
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

        let (text, requires_review) = if classification.is_drawing {
            let vision = self.vision.as_deref().ok_or_else(|| {
                SovereignError::Unavailable(format!(
                    "VisionClient is required for drawing/P&ID VLM tiling on {}",
                    logical_source_path.display()
                ))
            })?;
            let merged = tile_and_describe_drawing(image_path, vision, None).await?;
            let mut body = format_vlm_kb_text(&merged, &ocr_out.full_text);
            if let Some(prefix) = extra_text.map(str::trim).filter(|s| !s.is_empty()) {
                body = format!("{prefix}\n\n{body}");
            }
            (body, true)
        } else {
            let body = match extra_text.map(str::trim).filter(|s| !s.is_empty()) {
                Some(prefix) if !ocr_out.full_text.trim().is_empty() => {
                    format!("{prefix}\n\n{}", ocr_out.full_text)
                }
                Some(prefix) => prefix.to_string(),
                None => ocr_out.full_text,
            };
            (body, false)
        };

        let doc = KbDocInput {
            title,
            source_path,
            text,
            page,
            requires_review,
        };
        let doc_id = kb.ingest_text(&doc)?;
        let mut report = IngestReport::default();
        report.record_doc(doc_id, requires_review);
        Ok(report)
    }
}
