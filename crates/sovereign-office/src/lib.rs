//! Deterministic Office deliverable generator (xlsx, docx, pptx).
//! INGEST implements I3 in this crate.

pub fn office_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
