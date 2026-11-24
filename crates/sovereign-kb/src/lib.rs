//! Embedded SQLite FTS5 + vector cosine + deterministic tag graph store.
//! INGEST implements I1 in this crate.

pub fn kb_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
