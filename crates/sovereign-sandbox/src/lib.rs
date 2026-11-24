//! Isolated code execution sandbox (Windows AppContainer + JobObject, Linux bwrap).
//! INGEST implements I4 in this crate.

pub fn sandbox_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
