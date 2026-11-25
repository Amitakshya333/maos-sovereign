//! Embedding trait, ONNX availability check, and cosine similarity helpers.

use sovereign_types::{Result, SovereignError};
use std::path::PathBuf;

/// Abstraction over text embedding providers.
pub trait Embedder: Send + Sync {
    /// Compute an embedding vector for `text`, or return `SovereignError::Unavailable`
    /// when local embedding weights/runtime are not available.
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
}

/// Default CPU ONNX MiniLM embedder check.
///
/// Per `docs/ASSETS.md`, only `model.safetensors` (not an ONNX MiniLM model) is present on
/// disk by default, so this embedder logs the unavailability and returns
/// `Err(SovereignError::Unavailable(...))`, triggering a clean fallback to FTS5-only mode.
#[derive(Debug, Clone, Default)]
pub struct OnnxMiniLmEmbedder {
    pub model_onnx_path: Option<PathBuf>,
    pub tokenizer_json_path: Option<PathBuf>,
}

impl OnnxMiniLmEmbedder {
    pub fn new(model_onnx_path: Option<PathBuf>, tokenizer_json_path: Option<PathBuf>) -> Self {
        Self {
            model_onnx_path,
            tokenizer_json_path,
        }
    }
}

impl Embedder for OnnxMiniLmEmbedder {
    fn embed(&self, _text: &str) -> Result<Vec<f32>> {
        let reason = match &self.model_onnx_path {
            Some(path) if !path.as_os_str().is_empty() && path.exists() => {
                format!(
                    "ONNX MiniLM runtime backend is not enabled for '{}' (falling back to FTS5-only)",
                    path.display()
                )
            }
            Some(path) if !path.as_os_str().is_empty() => {
                format!(
                    "ONNX MiniLM model not found at '{}' (falling back to FTS5-only)",
                    path.display()
                )
            }
            _ => "no ONNX MiniLM embedding model configured on disk (falling back to FTS5-only)"
                .to_string(),
        };
        tracing::warn!(target: "sovereign_kb::embedder", "{reason}");
        Err(SovereignError::Unavailable(reason))
    }
}

/// Encode `f32` vector as little-endian bytes for SQLite BLOB storage.
pub fn encode_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(vec));
    for &val in vec {
        bytes.extend_from_slice(&val.to_le_bytes());
    }
    bytes
}

/// Decode little-endian SQLite BLOB bytes back into a `Vec<f32>`.
pub fn decode_f32_le(bytes: &[u8]) -> Result<Vec<f32>> {
    if !bytes.len().is_multiple_of(4) {
        return Err(SovereignError::Internal(format!(
            "corrupt embedding blob length: {} is not a multiple of 4",
            bytes.len()
        )));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect())
}

/// Cosine similarity between two `f32` slices; returns `0.0` on empty, mismatched, or zero-norm vectors.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom == 0.0 || !denom.is_finite() {
        0.0
    } else {
        dot / denom
    }
}
