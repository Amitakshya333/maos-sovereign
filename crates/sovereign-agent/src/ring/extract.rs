use crate::ring::types::{RingError, RingResult};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

pub type ExtractFuture<'a, T> = Pin<Box<dyn Future<Output = RingResult<T>> + Send + 'a>>;

pub const PLAIN_TEXT_EXTENSIONS: &[&str] = &["txt", "md", "csv", "json", "log"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedText {
    pub pages: Vec<String>,
    pub kind: String,
    pub truncated: bool,
    #[serde(default)]
    pub requires_review: bool,
}

pub trait DocExtractor: Send + Sync {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText>;

    /// Extension hook allowing `inspector` (A7) to run vision on sparse-OCR images only.
    fn extract_for_agent<'a>(
        &'a self,
        bytes: Vec<u8>,
        name: &'a str,
        _allow_vision: bool,
    ) -> ExtractFuture<'a, ExtractedText> {
        self.extract(bytes, name)
    }
}

pub fn file_ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_plain_text_ext(ext: &str) -> bool {
    PLAIN_TEXT_EXTENSIONS.contains(&ext)
}

pub fn extract_plain_text_bytes(bytes: &[u8], ext: &str) -> RingResult<ExtractedText> {
    if !is_plain_text_ext(ext) {
        return Err(RingError::new(
            "extract_unsupported",
            format!("no extractor available for '.{ext}'"),
        ));
    }
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| RingError::invalid_input(format!("document is not valid UTF-8 text: {e}")))?;
    Ok(ExtractedText {
        pages: vec![text],
        kind: ext.to_owned(),
        truncated: false,
        requires_review: false,
    })
}

/// Lightweight text-only [`DocExtractor`] for `txt`, `md`, `csv`, `json`, and `log` files.
pub struct PlainTextExtractor;

impl DocExtractor for PlainTextExtractor {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            let ext = file_ext_lower(name);
            extract_plain_text_bytes(&bytes, &ext)
        })
    }
}
