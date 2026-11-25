use crate::config::SovereignConfig;
use sovereign_ingest::{IngestPipeline, OarOcrConfig, OarOcrEngine, PdfExtractor, PdfiumExtractor};
use sovereign_kb::SqliteKbStore;
use sovereign_types::{OcrEngine, Result};
use std::sync::Arc;

/// Open `<data_dir>/kb.sqlite` with `SqliteKbStore`.
pub fn open_kb_store(cfg: &SovereignConfig) -> Result<Arc<SqliteKbStore>> {
    let store = SqliteKbStore::open(cfg.kb_db_path())?;
    Ok(Arc::new(store))
}

/// Build an [`IngestPipeline`] from configured PDFium and PP-OCRv5 asset paths.
///
/// Missing or unloadable external binaries degrade cleanly to `None` with a warning log,
/// preserving UTF-8 text ingestion while failing closed (`Unavailable`) only for PDF/image
/// files requiring the missing extractor.
pub fn build_ingest_pipeline(cfg: &SovereignConfig) -> IngestPipeline {
    let pdf = build_optional_pdf(cfg);
    let ocr = build_optional_ocr(cfg);
    IngestPipeline::new()
        .with_optional_pdf(pdf)
        .with_optional_ocr(ocr)
}

fn build_optional_pdf(cfg: &SovereignConfig) -> Option<Arc<dyn PdfExtractor>> {
    let dir = cfg.pdfium_lib_dir.as_ref()?;
    let extractor = PdfiumExtractor::new(dir);
    match extractor.check_available() {
        Ok(()) => Some(Arc::new(extractor)),
        Err(err) => {
            tracing::warn!(
                path = %dir.display(),
                error = %err,
                "PDFium unavailable; PDF ingestion disabled"
            );
            None
        }
    }
}

fn build_optional_ocr(cfg: &SovereignConfig) -> Option<Arc<dyn OcrEngine>> {
    let (Some(det), Some(rec), Some(dict)) = (
        cfg.ocr_det_model_path.as_ref(),
        cfg.ocr_rec_model_path.as_ref(),
        cfg.ocr_dict_path.as_ref(),
    ) else {
        tracing::warn!("OCR paths not fully configured; image OCR disabled");
        return None;
    };

    let ocr_cfg = OarOcrConfig::new(det, rec, dict)
        .with_det_limit_side_len(cfg.ocr_det_limit_side_len)
        .with_det_unclip_ratio(cfg.ocr_det_unclip_ratio);

    match OarOcrEngine::new(ocr_cfg) {
        Ok(engine) => Some(Arc::new(engine)),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "PP-OCRv5 ONNX unavailable; image OCR disabled"
            );
            None
        }
    }
}
