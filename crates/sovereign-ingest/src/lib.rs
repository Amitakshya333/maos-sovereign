#![forbid(unsafe_code)]
//! PDFium text/raster + oar-ocr PP-OCRv5 + VLM tiled P&ID ingestion pipeline.

pub mod extract;
pub mod ocr;
pub mod pdf;
pub mod pipeline;
mod temp;
pub mod vlm;

pub use extract::{Cell, DocKind, ExtractLimits, ExtractedDoc, PageText, Table, TextSource};
pub use ocr::{
    install_ocr_ort_environment, OarOcrConfig, OarOcrEngine, DEFAULT_DET_LIMIT_SIDE_LEN,
    DEFAULT_DET_UNCLIP_RATIO,
};
pub use pdf::{
    PdfExtractor, PdfPageContent, PdfiumExtractor, DEFAULT_RENDER_TARGET_WIDTH,
    DEFAULT_SPARSE_TEXT_THRESHOLD,
};
pub use pipeline::{
    FailedFile, FileIngestRecord, FileIngestStatus, IngestPipeline, IngestReport, IngestWarning,
    WARNING_VISION_UNAVAILABLE,
};
pub use vlm::{
    classify_drawing, filename_hints_drawing, format_vlm_kb_text, merge_tile_facts,
    parse_vlm_tile_json, tile_and_describe_drawing, DrawingClassification, VlmTileFacts,
    MAX_DRAWING_PROSE_CHARS, MIN_DRAWING_TAG_COUNT, VLM_TILE_PROMPT,
};

pub fn ingest_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
