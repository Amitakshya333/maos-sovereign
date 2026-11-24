//! Multi-step Ring agent loop, bot personas, tool registry, and approvals.
//! CORE implements C3 in this crate.

pub fn agent_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
