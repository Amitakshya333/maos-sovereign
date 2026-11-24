//! Process-tree socket monitor and air-gap canary.
//! INGEST implements I5 in this crate.

pub fn netmon_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
