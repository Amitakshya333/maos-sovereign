use crate::pdf::{PdfExtractor, DEFAULT_SPARSE_TEXT_THRESHOLD};
use crate::temp::TempWorkDir;
use crate::vlm::{classify_drawing, format_vlm_kb_text, tile_and_describe_drawing};
use serde::{Deserialize, Serialize};
use sovereign_types::{
    KbDocInput, KbHit, KbStore, OcrEngine, Result, SovereignError, VisionClient,
};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Machine-readable warning code emitted when a drawing/P&ID is ingested via OCR
/// fallback because no Vision LLM client was available.
pub const WARNING_VISION_UNAVAILABLE: &str = "vision_unavailable";
const MAX_TEXT_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_IMAGE_FILE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_IMAGE_SIDE_PX: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
const MAX_KB_PDF_PAGES: u32 = 200;

/// Preflight image byte length and header dimensions before full pixel decode.
pub(crate) fn check_image_safety(path: &Path) -> Result<()> {
    let meta = std::fs::metadata(path).map_err(|e| {
        SovereignError::Io(format!("failed to inspect image {}: {e}", path.display()))
    })?;
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(SovereignError::InvalidInput(format!(
            "image {} exceeds {} byte limit",
            path.display(),
            MAX_IMAGE_FILE_BYTES
        )));
    }
    let reader = image::ImageReader::open(path)
        .map_err(|e| {
            SovereignError::InvalidInput(format!("failed to open image {}: {e}", path.display()))
        })?
        .with_guessed_format()
        .map_err(|e| {
            SovereignError::InvalidInput(format!(
                "failed to detect image format for {}: {e}",
                path.display()
            ))
        })?;
    let (width, height) = reader.into_dimensions().map_err(|e| {
        SovereignError::InvalidInput(format!(
            "failed to read image dimensions for {}: {e}",
            path.display()
        ))
    })?;
    let pixels = (width as u64).saturating_mul(height as u64);
    if width > MAX_IMAGE_SIDE_PX || height > MAX_IMAGE_SIDE_PX || pixels > MAX_IMAGE_PIXELS {
        return Err(SovereignError::InvalidInput(format!(
            "image {} dimensions ({width}x{height}) exceed safety limit",
            path.display()
        )));
    }
    Ok(())
}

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
    deny_roots: Vec<PathBuf>,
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
            deny_roots: Vec::new(),
        }
    }

    pub fn with_deny_roots(mut self, deny_roots: Vec<PathBuf>) -> Self {
        self.deny_roots = deny_roots;
        self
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

    pub(crate) fn pdf_backend(&self) -> Option<&Arc<dyn PdfExtractor>> {
        self.pdf.as_ref()
    }

    pub(crate) fn ocr_backend(&self) -> Option<&Arc<dyn OcrEngine>> {
        self.ocr.as_ref()
    }

    /// Ingest either a single file or recursively ingest all supported files in a directory.
    pub async fn ingest_path(&self, path: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if is_reparse_or_symlink(path) {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing symlink/junction ingestion target: {}",
                path.display()
            )));
        }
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

    /// Ingest either a single file or directory via a custom [`KbDocInput`] sink closure,
    /// enabling callers (such as scoped telemetry/KB writers) to attach metadata without changing
    /// [`KbStore`].
    pub async fn ingest_path_with<F>(&self, path: &Path, ingest_fn: F) -> Result<IngestReport>
    where
        F: Fn(&KbDocInput) -> Result<String> + Send + Sync,
    {
        let adapter = FnKbStore { ingest_fn };
        self.ingest_path(path, &adapter).await
    }

    /// Recursively ingest all supported files under `dir`.
    ///
    /// Never follows symlinks or NTFS junctions, prevents directory cycles using a canonical
    /// visited set, enforces `deny_roots`, and records relative display paths under `dir`.
    /// Per-file errors are recorded in [`IngestReport::failed_files`] and
    /// [`IngestReport::file_outcomes`] without aborting healthy files in the batch.
    /// Returns `Err(...)` only when zero files were indexed across the directory.
    pub async fn ingest_dir(&self, dir: &Path, kb: &dyn KbStore) -> Result<IngestReport> {
        if is_reparse_or_symlink(dir) {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing symlink/junction ingestion directory: {}",
                dir.display()
            )));
        }
        if !dir.is_dir() {
            return Err(SovereignError::Io(format!(
                "not a directory: {}",
                dir.display()
            )));
        }

        let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
            SovereignError::Io(format!(
                "failed to canonicalize ingest dir {}: {e}",
                dir.display()
            ))
        })?;
        let canon_deny = canonicalize_deny_roots(&self.deny_roots);
        if is_under_deny_root(&canon_dir, &canon_deny) {
            return Err(SovereignError::PolicyDenied(format!(
                "ingestion directory {} overlaps protected deny root",
                dir.display()
            )));
        }

        let mut report = IngestReport::default();
        let mut visited_dirs = std::collections::HashSet::new();
        visited_dirs.insert(canon_dir);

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
                if is_reparse_or_symlink(&p) {
                    tracing::warn!(
                        path = %p.display(),
                        "skipping symlink/junction entry during KB directory walk"
                    );
                    report.skipped_files.push(p);
                    continue;
                }
                let Ok(ftype) = entry.file_type() else {
                    report.skipped_files.push(p);
                    continue;
                };
                if ftype.is_dir() {
                    let Ok(canon_sub) = std::fs::canonicalize(&p) else {
                        report.skipped_files.push(p);
                        continue;
                    };
                    if is_under_deny_root(&canon_sub, &canon_deny)
                        || !visited_dirs.insert(canon_sub)
                    {
                        tracing::warn!(
                            path = %p.display(),
                            "skipping protected or cyclic directory during KB walk"
                        );
                        report.skipped_files.push(p);
                        continue;
                    }
                    stack.push(p);
                } else if ftype.is_file() {
                    let Ok(canon_file) = std::fs::canonicalize(&p) else {
                        report.skipped_files.push(p);
                        continue;
                    };
                    if is_under_deny_root(&canon_file, &canon_deny) {
                        tracing::warn!(
                            path = %p.display(),
                            "skipping file inside protected deny root during KB walk"
                        );
                        report.skipped_files.push(p);
                        continue;
                    }
                    files.push(p);
                }
            }
        }
        files.sort();

        let mut all_unavailable = true;
        for file_path in files {
            if classify_extension(&file_path) == FileKind::Unsupported {
                report.skipped_files.push(file_path);
                continue;
            }
            let logical_source = relative_source_path(dir, &file_path);
            match self
                .ingest_file_with_source(&file_path, &logical_source, kb)
                .await
            {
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
                "no indexable files ingested from {} (skipped {} unsupported/untraversed file(s))",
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
        if is_reparse_or_symlink(path) {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing symlink/junction file: {}",
                path.display()
            )));
        }
        let canon_deny = canonicalize_deny_roots(&self.deny_roots);
        if let Ok(canon_file) = std::fs::canonicalize(path) {
            if is_under_deny_root(&canon_file, &canon_deny) {
                return Err(SovereignError::PolicyDenied(format!(
                    "refusing file inside protected deny root: {}",
                    path.display()
                )));
            }
        }
        let logical_source = PathBuf::from(file_title(path));
        self.ingest_file_with_source(path, &logical_source, kb)
            .await
    }

    async fn ingest_file_with_source(
        &self,
        path: &Path,
        logical_source: &Path,
        kb: &dyn KbStore,
    ) -> Result<IngestReport> {
        if !path.is_file() {
            return Err(SovereignError::Io(format!(
                "file not found: {}",
                path.display()
            )));
        }

        let mut report = match classify_extension(path) {
            FileKind::Text => self.ingest_text_file(path, logical_source, kb)?,
            FileKind::Image => self.ingest_image_file(path, logical_source, kb).await?,
            FileKind::Pdf => self.ingest_pdf_file(path, logical_source, kb).await?,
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

    fn ingest_text_file(
        &self,
        path: &Path,
        logical_source: &Path,
        kb: &dyn KbStore,
    ) -> Result<IngestReport> {
        let file = std::fs::File::open(path).map_err(|e| {
            SovereignError::Io(format!("failed to read UTF-8 file {}: {e}", path.display()))
        })?;
        let mut raw = Vec::new();
        file.take(MAX_TEXT_FILE_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| {
                SovereignError::Io(format!("failed to read UTF-8 file {}: {e}", path.display()))
            })?;
        if raw.len() as u64 > MAX_TEXT_FILE_BYTES {
            return Err(SovereignError::InvalidInput(format!(
                "text file {} exceeds {} byte limit",
                path.display(),
                MAX_TEXT_FILE_BYTES
            )));
        }
        let text = String::from_utf8(raw).map_err(|e| {
            SovereignError::Io(format!("failed to read UTF-8 file {}: {e}", path.display()))
        })?;

        let doc = KbDocInput {
            title: file_title(path),
            source_path: format_logical_source(logical_source),
            text,
            page: None,
            requires_review: false,
        };
        let doc_id = kb.ingest_text(&doc)?;
        let mut report = IngestReport::default();
        report.record_doc(doc_id, false);
        Ok(report)
    }

    async fn ingest_image_file(
        &self,
        path: &Path,
        logical_source: &Path,
        kb: &dyn KbStore,
    ) -> Result<IngestReport> {
        let prepared = self
            .prepare_visual_asset(path, logical_source, path, None, None)
            .await?;
        let doc_id = kb.ingest_text(&prepared.doc)?;
        let mut report = IngestReport::default();
        report.record_doc(doc_id, prepared.doc.requires_review);
        if let Some(warning) = prepared.warning {
            report.warnings.push(warning);
        }
        Ok(report)
    }

    async fn ingest_pdf_file(
        &self,
        path: &Path,
        logical_source: &Path,
        kb: &dyn KbStore,
    ) -> Result<IngestReport> {
        let pdf = self
            .pdf
            .as_deref()
            .ok_or_else(|| SovereignError::Unavailable("PDF extractor is not configured".into()))?;

        let render_dir = TempWorkDir::new("sovereign_pdf_pages")?;
        let pages = pdf.extract_pages_capped(
            path,
            self.sparse_pdf_threshold,
            Some(MAX_KB_PDF_PAGES),
            render_dir.path(),
        )?;
        let source_path = format_logical_source(logical_source);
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
                    .prepare_visual_asset(
                        path,
                        logical_source,
                        rendered_png,
                        Some(page.page_number),
                        prefix,
                    )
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
        actual_file_path: &Path,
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
        let source_path = format_logical_source(logical_source_path);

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
                        actual_file_path.display()
                    );
                    tracing::warn!(
                        path = %actual_file_path.display(),
                        page = ?page,
                        code = WARNING_VISION_UNAVAILABLE,
                        "{message}"
                    );
                    warning = Some(IngestWarning {
                        path: actual_file_path.to_path_buf(),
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

pub(crate) fn combine_text_with_prefix(extra_text: Option<&str>, ocr_text: &str) -> String {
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

fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        if meta.file_type().is_symlink() {
            return true;
        }
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn canonicalize_deny_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect()
}

fn is_under_deny_root(canon_path: &Path, canon_deny: &[PathBuf]) -> bool {
    canon_deny.iter().any(|deny| canon_path.starts_with(deny))
}

fn relative_source_path(root: &Path, file: &Path) -> PathBuf {
    let root_label = root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    match (root_label, file.strip_prefix(root).ok()) {
        (Some(label), Some(rel)) => Path::new(label).join(rel),
        (_, Some(rel)) => rel.to_path_buf(),
        _ => PathBuf::from(file_title(file)),
    }
}

fn format_logical_source(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct FnKbStore<F> {
    ingest_fn: F,
}

impl<F> KbStore for FnKbStore<F>
where
    F: Fn(&KbDocInput) -> Result<String> + Send + Sync,
{
    fn ingest_text(&self, doc: &KbDocInput) -> Result<String> {
        (self.ingest_fn)(doc)
    }

    fn search(&self, _query: &str, _limit: usize) -> Result<Vec<KbHit>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod scoped_tests {
    use super::*;

    #[tokio::test]
    async fn ingest_path_with_forwards_docs_to_custom_sink() {
        let tmp = std::env::temp_dir().join(format!("maos_ingest_scoped_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("telemetry_sample.json");
        std::fs::write(&file, r#"{"metric":"rms","value":4.8}"#).unwrap();

        let kb = sovereign_kb::SqliteKbStore::open_in_memory().unwrap();
        let pipeline = IngestPipeline::new();
        let report = pipeline
            .ingest_path_with(&file, |doc| {
                kb.ingest_scoped_text(doc, "plant_a", Some("2026-12-07T10:00:00Z"))
            })
            .await
            .unwrap();
        assert_eq!(report.ingested_docs, 1);
        assert_eq!(
            kb.search_scoped("rms", Some("plant_a"), None, 5)
                .unwrap()
                .len(),
            1
        );
        assert!(kb
            .search_scoped("rms", Some("plant_b"), None, 5)
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
