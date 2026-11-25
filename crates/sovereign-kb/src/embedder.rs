//! Embedding trait, CPU ONNX MiniLM backend, and cosine similarity helpers.

use ort::environment::Environment;
use ort::logging::LogLevel;
use ort::session::Session;
use ort::value::Tensor;
use sovereign_types::{Result, SovereignError};
use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokenizers::Tokenizer;

const MAX_MINILM_SEQ_LEN: usize = 256;

static SHARED_ORT_ENV: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();

/// Initialize and return the single process-wide ONNX Runtime [`Environment`] (telemetry disabled).
pub fn shared_ort_environment() -> Result<&'static Environment> {
    let res = SHARED_ORT_ENV.get_or_init(|| {
        ort::init()
            .with_name("maos-sovereign")
            .with_telemetry(false)
            .build()
            .map_err(|e| e.to_string())
    });
    res.as_ref()
        .map_err(|msg| SovereignError::Unavailable(format!("ONNX Runtime init failed: {msg}")))
}

/// Abstraction over text embedding providers.
pub trait Embedder: Send + Sync {
    /// Compute an embedding vector for `text`, or return `SovereignError::Unavailable`
    /// when local embedding weights/runtime are not available.
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
}

struct MiniLmSession {
    session: Session,
    tokenizer: Tokenizer,
    has_token_type_ids: bool,
    sep_token_id: Option<u32>,
}

impl fmt::Debug for MiniLmSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MiniLmSession")
            .field("has_token_type_ids", &self.has_token_type_ids)
            .finish()
    }
}

/// CPU ONNX MiniLM (`all-MiniLM-L6-v2`) embedder.
///
/// Lazy-loads `model.onnx` + `tokenizer.json` on first `embed()` call; when weights are absent
/// or unloadable, logs once and returns `Err(SovereignError::Unavailable(...))`, triggering
/// graceful fallback to FTS5-only mode.
#[derive(Debug, Clone, Default)]
pub struct OnnxMiniLmEmbedder {
    pub model_onnx_path: Option<PathBuf>,
    pub tokenizer_json_path: Option<PathBuf>,
    runtime: Arc<OnceLock<std::result::Result<Arc<Mutex<MiniLmSession>>, String>>>,
}

impl OnnxMiniLmEmbedder {
    pub fn new(model_onnx_path: Option<PathBuf>, tokenizer_json_path: Option<PathBuf>) -> Self {
        Self {
            model_onnx_path,
            tokenizer_json_path,
            runtime: Arc::new(OnceLock::new()),
        }
    }

    fn resolve_tokenizer_path<'a>(&'a self, model_path: &'a Path) -> Option<PathBuf> {
        self.tokenizer_json_path
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
            .cloned()
            .or_else(|| model_path.parent().map(|dir| dir.join("tokenizer.json")))
    }

    fn load_runtime(&self) -> Result<&Arc<Mutex<MiniLmSession>>> {
        let cached = self.runtime.get_or_init(|| {
            let Some(ref model_path) = self
                .model_onnx_path
                .as_ref()
                .filter(|p| !p.as_os_str().is_empty())
            else {
                let reason =
                    "no ONNX MiniLM embedding model configured on disk (falling back to FTS5-only)"
                        .to_owned();
                tracing::warn!(target: "sovereign_kb::embedder", "{reason}");
                return Err(reason);
            };
            if !model_path.is_file() {
                let reason = format!(
                    "ONNX MiniLM model not found at '{}' (falling back to FTS5-only)",
                    model_path.display()
                );
                tracing::warn!(target: "sovereign_kb::embedder", "{reason}");
                return Err(reason);
            }
            let Some(tok_path) = self.resolve_tokenizer_path(model_path) else {
                let reason = format!(
                    "no tokenizer.json path resolvable for '{}' (falling back to FTS5-only)",
                    model_path.display()
                );
                tracing::warn!(target: "sovereign_kb::embedder", "{reason}");
                return Err(reason);
            };
            if !tok_path.is_file() {
                let reason = format!(
                    "ONNX MiniLM tokenizer not found at '{}' (falling back to FTS5-only)",
                    tok_path.display()
                );
                tracing::warn!(target: "sovereign_kb::embedder", "{reason}");
                return Err(reason);
            }

            let env = shared_ort_environment().map_err(|e| e.to_string())?;
            let mut builder = Session::builder(env)
                .map_err(|e| format!("failed creating ORT session builder: {e}"))?
                .with_log_level(LogLevel::Error)
                .map_err(|e| format!("failed setting ORT log level: {e}"))?
                .with_intra_threads(4)
                .map_err(|e| format!("failed configuring ORT intra threads: {e}"))?;
            let session = builder.commit_from_file(model_path).map_err(|e| {
                format!(
                    "failed loading ONNX MiniLM model '{}': {e}",
                    model_path.display()
                )
            })?;
            let tokenizer = Tokenizer::from_file(&tok_path).map_err(|e| {
                format!(
                    "failed loading MiniLM tokenizer '{}': {e}",
                    tok_path.display()
                )
            })?;
            let has_token_type_ids = session
                .inputs()
                .iter()
                .any(|inp| inp.name() == "token_type_ids");
            let sep_token_id = tokenizer.token_to_id("[SEP]");
            tracing::info!(
                target: "sovereign_kb::embedder",
                model = %model_path.display(),
                has_token_type_ids,
                "loaded CPU ONNX MiniLM embedder"
            );
            Ok(Arc::new(Mutex::new(MiniLmSession {
                session,
                tokenizer,
                has_token_type_ids,
                sep_token_id,
            })))
        });

        cached
            .as_ref()
            .map_err(|msg| SovereignError::Unavailable(msg.clone()))
    }
}

impl Embedder for OnnxMiniLmEmbedder {
    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let runtime = self.load_runtime()?;
        let mut guard = runtime
            .lock()
            .map_err(|_| SovereignError::Internal("MiniLM session mutex poisoned".into()))?;
        let MiniLmSession {
            session,
            tokenizer,
            has_token_type_ids,
            sep_token_id,
        } = &mut *guard;

        let encoding = tokenizer
            .encode(text, true)
            .map_err(|e| SovereignError::Internal(format!("MiniLM tokenization failed: {e}")))?;

        let raw_ids = encoding.get_ids();
        let raw_mask = encoding.get_attention_mask();
        let raw_types = encoding.get_type_ids();
        let seq_len = raw_ids.len().clamp(1, MAX_MINILM_SEQ_LEN);

        let mut input_ids: Vec<i64> = if raw_ids.is_empty() {
            vec![0]
        } else {
            raw_ids[..seq_len].iter().map(|&id| i64::from(id)).collect()
        };
        if raw_ids.len() > MAX_MINILM_SEQ_LEN {
            if let Some(sep_id) = *sep_token_id {
                if let Some(last) = input_ids.last_mut() {
                    *last = i64::from(sep_id);
                }
            }
        }
        let attn_mask: Vec<i64> = if raw_mask.is_empty() {
            vec![1]
        } else {
            raw_mask[..seq_len].iter().map(|&m| i64::from(m)).collect()
        };
        let type_ids: Vec<i64> = if raw_types.len() >= seq_len {
            raw_types[..seq_len].iter().map(|&t| i64::from(t)).collect()
        } else {
            vec![0; seq_len]
        };

        let t_ids = Tensor::from_array(([1usize, seq_len], input_ids))
            .map_err(|e| SovereignError::Internal(format!("ORT input_ids tensor: {e}")))?;
        let t_mask = Tensor::from_array(([1usize, seq_len], attn_mask.clone()))
            .map_err(|e| SovereignError::Internal(format!("ORT attention_mask tensor: {e}")))?;

        let mut inputs = ort::inputs![
            "input_ids" => t_ids,
            "attention_mask" => t_mask,
        ];
        if *has_token_type_ids {
            let t_types = Tensor::from_array(([1usize, seq_len], type_ids))
                .map_err(|e| SovereignError::Internal(format!("ORT token_type_ids tensor: {e}")))?;
            inputs.push((Cow::Borrowed("token_type_ids"), t_types.into()));
        }

        let outputs = session
            .run(inputs)
            .map_err(|e| SovereignError::Internal(format!("ONNX MiniLM inference failed: {e}")))?;
        if outputs.len() == 0 {
            return Err(SovereignError::Internal(
                "ONNX MiniLM model returned 0 outputs".into(),
            ));
        }

        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| SovereignError::Internal(format!("ORT output extract failed: {e}")))?;

        let mut pooled = match shape.len() {
            3 => {
                let out_seq = shape[1].max(0) as usize;
                let hidden = shape[2].max(0) as usize;
                if hidden == 0 || data.len() < out_seq * hidden {
                    return Err(SovereignError::Internal(format!(
                        "unexpected 3D MiniLM output shape {shape:?}"
                    )));
                }
                let mut acc = vec![0.0_f32; hidden];
                let mut mask_sum = 0.0_f32;
                for (t, &mask) in attn_mask.iter().enumerate().take(out_seq) {
                    if mask > 0 {
                        mask_sum += 1.0;
                        let offset = t * hidden;
                        for (dst, &src) in acc.iter_mut().zip(&data[offset..offset + hidden]) {
                            *dst += src;
                        }
                    }
                }
                let denom = mask_sum.max(1e-9);
                for val in &mut acc {
                    *val /= denom;
                }
                acc
            }
            2 => {
                let hidden = shape[1].max(0) as usize;
                if hidden == 0 || data.len() < hidden {
                    return Err(SovereignError::Internal(format!(
                        "unexpected 2D MiniLM output shape {shape:?}"
                    )));
                }
                data[..hidden].to_vec()
            }
            _ => {
                return Err(SovereignError::Internal(format!(
                    "unsupported MiniLM output tensor rank {}: {shape:?}",
                    shape.len()
                )));
            }
        };

        let norm = pooled.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !norm.is_finite() || norm <= 1e-12 {
            return Err(SovereignError::Internal(
                "ONNX MiniLM produced zero or non-finite embedding norm".into(),
            ));
        }
        for val in &mut pooled {
            *val /= norm;
        }
        Ok(pooled)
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
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&chunk| f32::from_le_bytes(chunk))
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
