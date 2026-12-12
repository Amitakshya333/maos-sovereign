use pdfium_render::prelude::*;
use sovereign_types::{Result, SovereignError};
use std::path::{Path, PathBuf};

/// Minimum trimmed character count for a PDF page to be treated as having an
/// embedded text layer; pages below this threshold are rasterized for OCR.
pub const DEFAULT_SPARSE_TEXT_THRESHOLD: usize = 50;

/// Stage 0 measured PDF rasterization target width in pixels.
pub const DEFAULT_RENDER_TARGET_WIDTH: i32 = 1200;

/// Extracted content for a single PDF page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfPageContent {
    /// 1-based page number.
    pub page_number: u32,
    /// Raw text extracted from the PDF text layer.
    pub text: String,
    /// Path to a rasterized PNG image when the text layer was sparse.
    pub rendered_image_path: Option<PathBuf>,
}

/// Abstraction over PDF text extraction + sparse-page rasterization so unit
/// tests can exercise fallback logic without native PDFium binaries.
pub trait PdfExtractor: Send + Sync {
    /// Extract text per page; render pages with `< sparse_threshold` trimmed
    /// characters into `render_dir` and set `rendered_image_path`.
    fn extract_pages(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>>;

    /// Extract up to `max_pages` pages without rasterizing pages past the cap.
    fn extract_pages_capped(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        max_pages: Option<u32>,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        let mut pages = self.extract_pages(pdf_path, sparse_threshold, render_dir)?;
        if let Some(cap) = max_pages {
            pages.truncate(cap as usize);
        }
        Ok(pages)
    }
}

/// PDF extractor backed by dynamically loaded `pdfium.dll` / `libpdfium.so`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfiumExtractor {
    pdfium_lib_dir: PathBuf,
    render_target_width: i32,
}

impl PdfiumExtractor {
    /// Create a PDFium extractor looking for the platform library inside `pdfium_lib_dir`.
    pub fn new(pdfium_lib_dir: impl Into<PathBuf>) -> Self {
        Self {
            pdfium_lib_dir: pdfium_lib_dir.into(),
            render_target_width: DEFAULT_RENDER_TARGET_WIDTH,
        }
    }

    /// Override the rasterization target width in pixels (defaults to `1200`).
    pub fn with_target_width(mut self, width: i32) -> Self {
        self.render_target_width = width;
        self
    }

    /// Expected path to the platform PDFium shared library.
    pub fn library_path(&self) -> PathBuf {
        let looks_like_shared_lib = self.pdfium_lib_dir.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("dll")
                || ext.eq_ignore_ascii_case("so")
                || ext.eq_ignore_ascii_case("dylib")
        });
        if looks_like_shared_lib || self.pdfium_lib_dir.is_file() {
            self.pdfium_lib_dir.clone()
        } else {
            Pdfium::pdfium_platform_library_name_at_path(&self.pdfium_lib_dir)
        }
    }

    fn bind_pdfium(&self) -> Result<Pdfium> {
        let lib_path = self.library_path();
        if !lib_path.is_file() {
            return Err(SovereignError::Unavailable(format!(
                "pdfium library missing at {}",
                lib_path.display()
            )));
        }

        let bindings = Pdfium::bind_to_library(&lib_path).map_err(|e| {
            SovereignError::Unavailable(format!(
                "failed to bind pdfium at {}: {e:?}",
                lib_path.display()
            ))
        })?;

        Ok(Pdfium::new(bindings))
    }

    /// Check whether the PDFium dynamic library exists and can be bound.
    pub fn check_available(&self) -> Result<()> {
        let _ = self.bind_pdfium()?;
        Ok(())
    }
}

impl PdfiumExtractor {
    fn extract_pages_inner(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        max_pages: Option<u32>,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        if !pdf_path.is_file() {
            return Err(SovereignError::Io(format!(
                "PDF file not found: {}",
                pdf_path.display()
            )));
        }

        let pdfium = self.bind_pdfium()?;
        let doc = pdfium.load_pdf_from_file(pdf_path, None).map_err(|e| {
            SovereignError::Io(format!("failed to load PDF {}: {e:?}", pdf_path.display()))
        })?;

        let total_pages = doc.pages().len() as usize;
        let cap = max_pages.map(|c| c as usize).unwrap_or(total_pages).min(total_pages);
        let render_config = PdfRenderConfig::new().set_target_width(self.render_target_width);
        let mut pages_out = Vec::with_capacity(cap);

        for (idx, page) in doc.pages().iter().take(cap).enumerate() {
            let page_number = u32::try_from(idx + 1)
                .map_err(|_| SovereignError::Internal("PDF page index overflow".into()))?;

            let text = page
                .text()
                .map_err(|e| {
                    SovereignError::Internal(format!(
                        "failed to extract text from {} page {page_number}: {e:?}",
                        pdf_path.display()
                    ))
                })?
                .all();

            let rendered_image_path = if text.trim().chars().count() < sparse_threshold {
                std::fs::create_dir_all(render_dir).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to create PDF render directory {}: {e}",
                        render_dir.display()
                    ))
                })?;

                let bitmap = page.render_with_config(&render_config).map_err(|e| {
                    SovereignError::Internal(format!(
                        "failed to render {} page {page_number}: {e:?}",
                        pdf_path.display()
                    ))
                })?;

                let out_png = render_dir.join(format!("page_{page_number}.png"));
                bitmap.as_image().into_rgb8().save(&out_png).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to save rendered PDF page {}: {e}",
                        out_png.display()
                    ))
                })?;
                Some(out_png)
            } else {
                None
            };

            pages_out.push(PdfPageContent {
                page_number,
                text,
                rendered_image_path,
            });
        }

        Ok(pages_out)
    }
}

impl PdfExtractor for PdfiumExtractor {
    fn extract_pages(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        self.extract_pages_inner(pdf_path, sparse_threshold, None, render_dir)
    }

    fn extract_pages_capped(
        &self,
        pdf_path: &Path,
        sparse_threshold: usize,
        max_pages: Option<u32>,
        render_dir: &Path,
    ) -> Result<Vec<PdfPageContent>> {
        self.extract_pages_inner(pdf_path, sparse_threshold, max_pages, render_dir)
    }
}
