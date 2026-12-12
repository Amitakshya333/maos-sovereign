use oar_ocr::domain::tasks::TextDetectionConfig;
use oar_ocr::oarocr::{OAROCRBuilder, OAROCR};
use oar_ocr::processors::LimitType;
use oar_ocr::utils::load_image;
use sovereign_types::{OcrEngine, OcrOutput, OcrRegion, Result, SovereignError};
use std::path::{Path, PathBuf};

/// Stage 0 measured detection limit on the longest image side.
pub const DEFAULT_DET_LIMIT_SIDE_LEN: u32 = 2200;
/// Stage 0 measured detection box unclip ratio.
pub const DEFAULT_DET_UNCLIP_RATIO: f32 = 1.8;

/// Configuration for the local PaddleOCR PP-OCRv5 engine via `oar-ocr`.
#[derive(Debug, Clone, PartialEq)]
pub struct OarOcrConfig {
    pub det_model_path: PathBuf,
    pub rec_model_path: PathBuf,
    pub dict_path: PathBuf,
    pub det_limit_side_len: u32,
    pub det_unclip_ratio: f32,
}

impl OarOcrConfig {
    /// Create a new config using Stage 0 measured detection defaults (`2200`, `1.8`).
    pub fn new(
        det_model_path: impl Into<PathBuf>,
        rec_model_path: impl Into<PathBuf>,
        dict_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            det_model_path: det_model_path.into(),
            rec_model_path: rec_model_path.into(),
            dict_path: dict_path.into(),
            det_limit_side_len: DEFAULT_DET_LIMIT_SIDE_LEN,
            det_unclip_ratio: DEFAULT_DET_UNCLIP_RATIO,
        }
    }

    /// Override the maximum side length used during text detection.
    pub fn with_det_limit_side_len(mut self, limit_side_len: u32) -> Self {
        self.det_limit_side_len = limit_side_len;
        self
    }

    /// Override the DBNet unclip ratio used during text detection.
    pub fn with_det_unclip_ratio(mut self, unclip_ratio: f32) -> Self {
        self.det_unclip_ratio = unclip_ratio;
        self
    }

    /// Verify all configured ONNX/dictionary files exist on disk.
    pub fn validate_paths(&self) -> Result<()> {
        for (label, path) in [
            ("detection model", &self.det_model_path),
            ("recognition model", &self.rec_model_path),
            ("dictionary", &self.dict_path),
        ] {
            if !path.is_file() {
                return Err(SovereignError::Unavailable(format!(
                    "OCR {label} missing at {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

/// Install an application-owned ONNX Runtime environment into `oar-ocr` so OCR and KB
/// embeddings share the single allowed process-wide ORT environment.
pub fn install_ocr_ort_environment(env: ort::environment::Environment) -> bool {
    oar_ocr::core::inference::set_ort_environment(env).is_ok()
}

/// Local PP-OCRv5 text detector + recognizer backed by `oar-ocr`.
pub struct OarOcrEngine {
    ocr: OAROCR,
}

impl OarOcrEngine {
    /// Load ONNX detection/recognition models and dictionary from disk.
    ///
    /// Returns [`SovereignError::Unavailable`] if any model file is missing.
    pub fn new(config: OarOcrConfig) -> Result<Self> {
        config.validate_paths()?;

        let det_config = TextDetectionConfig {
            limit_side_len: Some(config.det_limit_side_len),
            limit_type: Some(LimitType::Max),
            unclip_ratio: config.det_unclip_ratio,
            ..Default::default()
        };

        let ocr = OAROCRBuilder::new(
            &config.det_model_path,
            &config.rec_model_path,
            &config.dict_path,
        )
        .text_detection_config(det_config)
        .build()
        .map_err(|e| {
            SovereignError::Unavailable(format!("failed to initialize oar-ocr engine: {e}"))
        })?;

        Ok(Self { ocr })
    }
}

impl OcrEngine for OarOcrEngine {
    fn extract_text(&self, image_path: &Path) -> Result<OcrOutput> {
        if !image_path.is_file() {
            return Err(SovereignError::Io(format!(
                "image file not found: {}",
                image_path.display()
            )));
        }
        crate::pipeline::check_image_safety(image_path)?;

        let img = load_image(image_path).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "failed to decode image {}: {}",
                image_path.display(),
                format_error_chain(&e)
            ))
        })?;

        let results = self.ocr.predict(vec![img]).map_err(|e| {
            SovereignError::Internal(format!(
                "OCR inference failed for {}: {}",
                image_path.display(),
                format_error_chain(&e)
            ))
        })?;

        let mut regions = Vec::new();
        let mut lines = Vec::new();
        if let Some(page_res) = results.into_iter().next() {
            for region in page_res.text_regions {
                let text = region
                    .text
                    .as_ref()
                    .map(|t| t.to_string())
                    .unwrap_or_default();
                let confidence = region.confidence.unwrap_or(0.0);
                let bbox_raw = &region.bounding_box;
                let bbox = [
                    bbox_raw.x_min(),
                    bbox_raw.y_min(),
                    bbox_raw.x_max(),
                    bbox_raw.y_max(),
                ];
                if !text.trim().is_empty() {
                    lines.push(text.clone());
                }
                regions.push(OcrRegion {
                    text,
                    confidence,
                    bbox,
                });
            }
        }

        Ok(OcrOutput {
            full_text: lines.join("\n"),
            regions,
        })
    }
}

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(source) = cur {
        let s = source.to_string();
        if !parts.last().is_some_and(|prev| prev.contains(&s)) {
            parts.push(s);
        }
        cur = source.source();
    }
    parts.join(": ")
}
