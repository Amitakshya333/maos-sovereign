//! Hourly rollup rebuilds (`series_points` -> `series_hourly`, CONTRACTS 2.2).
//! Rebuilds are idempotent system jobs (admin only, no audit: buckets are
//! pure derivations of already-audited points).

use sovereign_types::{Result, SovereignError};

/// Rebuild hourly buckets for one source (or all when `None`).
/// Returns the bucket count for the rebuilt scope.
pub fn rebuild_hourly(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    source_id: Option<&str>,
) -> Result<u64> {
    if !caller.is_admin() {
        return Err(SovereignError::PolicyDenied(
            "hourly rollup rebuild is admin-only".into(),
        ));
    }
    db.rebuild_hourly_buckets(source_id)
}
