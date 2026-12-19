//! Embedded SQLite FTS5 + vector cosine + deterministic tag graph store.
//!
//! Implements I1 (`sovereign-kb`):
//! - Chunking (~800 chars with ~120 char overlap) preserving `page` and `requires_review`
//! - SQLite schema: `docs`, `chunks`, `chunks_fts` (FTS5), `vectors` (`f32` LE), `entities`, `edges`
//! - Safe FTS5 query sanitizer auto-quoting hyphenated/slashed tags (`P-12`, `P-101A/B`)
//! - Hybrid Reciprocal Rank Fusion (`k = 60`) combining FTS5 BM25 + vector cosine similarity
//! - `Embedder` trait with `OnnxMiniLmEmbedder` returning `SovereignError::Unavailable`
//!   when no ONNX MiniLM model is present, falling back cleanly to FTS5-only search
//! - Deterministic equipment & SOP/doc tag extraction and `graph_neighbors(tag)`

#![forbid(unsafe_code)]

pub mod chunker;
pub mod embedder;
pub mod fts;
pub mod store;
pub mod tags;

pub use ort;
pub use sovereign_vault as vault;
pub use chunker::{chunk_text, ChunkConfig, TextChunk, DEFAULT_CHUNK_OVERLAP, DEFAULT_CHUNK_SIZE};
pub use embedder::{
    cosine_similarity, decode_f32_le, encode_f32_le, shared_ort_environment, Embedder,
    OnnxMiniLmEmbedder,
};
pub use fts::{
    build_expanded_fts5_and_query, build_expanded_fts5_or_query, sanitize_fts5_content_query,
    sanitize_fts5_query,
};
pub use store::{Entity, GraphEdge, SqliteKbStore, DEFAULT_FTS_WEIGHT, RRF_K};
pub use tags::{extract_tags, ExtractedTag, TagKind};
pub use vault::{Caller, ClearanceLevel, DocAccess};

/// Crate version helper kept for workspace binary smoke checks.
pub fn kb_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
