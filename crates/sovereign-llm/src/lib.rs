//! `llama-server` supervisor, single-worker GPU queue, rule router, OpenAI client, and `VisionClient`.

pub mod client;
pub mod config;
pub mod job;
pub mod queue;
pub mod router;
pub mod supervisor;
pub mod vision;
pub mod vram;

pub use client::{
    parse_non_stream_completion, CompletionOptions, CompletionResponse, JsonSchemaResponseFormat,
    OpenAiCompatClient, OpenAiSseAssembler, StreamChunk, TokenUsage, ToolDefinition,
    ToolFunctionDef,
};
pub use config::{
    compute_file_sha256_chunked, infer_supports_thinking, CachedHashRecord, LlmRuntimeConfig,
    ModelEntry, ModelRegistry, ShaCacheStore,
};
pub use job::ChildProcessGuard;
pub use queue::{ConfiguredModelInfo, GpuCoordinator, GpuStatusSnapshot, JobPriority};
pub use router::{route_task, select_model_for_task};
pub use supervisor::{
    can_add_supervisor_slot, log_model_swap, LlamaServerSupervisor, LlmBackend, ResidentModelInfo,
};
pub use vision::{
    encode_image_as_data_url, image_mime_for_path, SovereignVisionClient, MAX_VISION_IMAGE_BYTES,
    MIN_VLM_OUTPUT_TOKENS,
};
pub use vram::{
    can_hold_dual_models, estimate_model_vram_mb, parse_nvidia_smi_csv, query_vram_nvidia_smi,
    SystemVramProbe, VramCache, VramProbe, VramSnapshot,
};

/// Crate version helper kept for workspace binary link checks.
pub fn llm_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
