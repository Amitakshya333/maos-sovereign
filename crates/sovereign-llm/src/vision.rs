use crate::client::CompletionOptions;
use crate::queue::{GpuCoordinator, JobPriority};
use async_trait::async_trait;
use sovereign_types::{ChatMessage, ChatRole, ModelRole, Result, SovereignError, VisionClient};
use std::path::Path;
use std::sync::Arc;

/// Maximum image file size allowed for local VLM inspection (20 MiB per `vision.ts`).
pub const MAX_VISION_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// Minimum VLM output token budget enforced by §3.
pub const MIN_VLM_OUTPUT_TOKENS: u32 = 1024;

/// [`VisionClient`] backed by [`GpuCoordinator`] routing to `ModelRole::Vision`.
pub struct SovereignVisionClient {
    coordinator: Arc<GpuCoordinator>,
    max_tokens: u32,
}

impl SovereignVisionClient {
    pub fn new(coordinator: Arc<GpuCoordinator>) -> Self {
        Self {
            coordinator,
            max_tokens: MIN_VLM_OUTPUT_TOKENS,
        }
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens.max(MIN_VLM_OUTPUT_TOKENS);
        self
    }
}

#[async_trait]
impl VisionClient for SovereignVisionClient {
    async fn describe_image(&self, path: &Path, prompt: &str) -> Result<String> {
        let data_url = encode_image_as_data_url(path)?;
        let msg = ChatMessage {
            role: ChatRole::User,
            content: prompt.to_owned(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: vec![data_url],
        };
        let opts = CompletionOptions {
            max_tokens: Some(self.max_tokens.max(MIN_VLM_OUTPUT_TOKENS)),
            temperature: Some(0.1),
            caller: Some("vision".to_owned()),
            ..CompletionOptions::default()
        };
        let resp = self
            .coordinator
            .complete(ModelRole::Vision, JobPriority::Ingest, vec![msg], opts)
            .await?;
        Ok(resp.content)
    }
}

/// Validate image extension/size bounds and encode bytes as a `data:image/<mime>;base64,...` URL.
pub fn encode_image_as_data_url(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path).map_err(|e| {
        SovereignError::Io(format!("vision image missing '{}': {e}", path.display()))
    })?;
    if !meta.is_file() {
        return Err(SovereignError::InvalidInput(format!(
            "vision image '{}' is not a regular file",
            path.display()
        )));
    }
    if meta.len() == 0 {
        return Err(SovereignError::InvalidInput(format!(
            "vision image '{}' is empty",
            path.display()
        )));
    }
    if meta.len() > MAX_VISION_IMAGE_BYTES {
        return Err(SovereignError::InvalidInput(format!(
            "vision image '{}' exceeds {} byte limit",
            path.display(),
            MAX_VISION_IMAGE_BYTES
        )));
    }

    let mime = image_mime_for_path(path)?;
    let bytes = std::fs::read(path).map_err(|e| {
        SovereignError::Io(format!(
            "failed reading vision image '{}': {e}",
            path.display()
        ))
    })?;
    let encoded = base64_encode(&bytes);
    Ok(format!("data:{mime};base64,{encoded}"))
}

pub fn image_mime_for_path(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => Ok("image/png"),
        Some("jpg" | "jpeg") => Ok("image/jpeg"),
        Some("webp") => Ok("image/webp"),
        Some("bmp") => Ok("image/bmp"),
        _ => Err(SovereignError::InvalidInput(format!(
            "unsupported image extension for vision model: '{}'",
            path.display()
        ))),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) & 0x3f] as char);
        out.push(TABLE[(triple >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple & 0x3f] as char
        } else {
            '='
        });
    }
    out
}
