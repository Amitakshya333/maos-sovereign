#![forbid(unsafe_code)]

//! Company memory vault skeleton (`CW-00` baseline).
//!
//! Platform packages (`CW-04`..`CW-10`) implement identity/scopes/labels, connectors,
//! discovery profiling/baselining, nightly Markdown digests, and bi-temporal facts here.

/// Crate version marker for workspace smoke and offline build verification.
pub fn vault_crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::vault_crate_version;

    #[test]
    fn vault_skeleton_compiles_and_exposes_version() {
        assert_eq!(vault_crate_version(), env!("CARGO_PKG_VERSION"));
    }
}
