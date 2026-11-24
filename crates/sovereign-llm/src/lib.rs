//! llama-server supervisor, GPU job queue, rule router, and VisionClient.
//! CORE implements C2 in this crate.

pub fn llm_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
