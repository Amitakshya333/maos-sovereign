#![forbid(unsafe_code)]

//! Deterministic safety verification and hash-chained audit ledger.
//! CORE implements C1 in this crate.

pub fn safety_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
