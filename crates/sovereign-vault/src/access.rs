//! Write authorization for scoped/labeled rows.

use crate::caller::{Caller, ClearanceLevel};
use crate::packs::{allowed_labels_for, min_level_for_labels, normalize_label, LabelPack};
use sovereign_types::{Result, SovereignError};

/// Target access label for a newly written row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocAccess {
    pub scope: String,
    pub labels: Vec<String>,
    pub clearance_level: i64,
}

impl DocAccess {
    /// Validate scope (trimmed, non-empty) and clearance level name; normalize labels.
    pub fn new(scope: &str, labels: Vec<String>, clearance: &str) -> Result<Self> {
        let scope = scope.trim().to_owned();
        if scope.is_empty() {
            return Err(SovereignError::InvalidInput("scope must not be empty".into()));
        }
        if scope.len() > 128 {
            return Err(SovereignError::InvalidInput(
                "scope must be at most 128 chars".into(),
            ));
        }
        if scope.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(SovereignError::InvalidInput(
                "scope must not contain whitespace or control characters".into(),
            ));
        }
        let level = ClearanceLevel::parse(clearance).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "unknown clearance '{clearance}': want public|internal|confidential|restricted"
            ))
        })?;
        let mut normalized: Vec<String> = labels
            .iter()
            .map(|l| normalize_label(l))
            .filter(|l| !l.is_empty())
            .collect();
        normalized.sort();
        normalized.dedup();
        Ok(Self {
            scope,
            labels: normalized,
            clearance_level: level.level(),
        })
    }
}

/// Authorize a write: auto-raise the level to the pack minimum. Non-admin
/// callers must own the scope, hold the level, and be cleared for every label.
pub fn authorize_write(
    caller: &Caller,
    packs: &[LabelPack],
    access: &DocAccess,
) -> Result<DocAccess> {
    let mut out = access.clone();
    let floor = min_level_for_labels(&out.labels, packs);
    out.clearance_level = out.clearance_level.max(floor.level());
    if caller.is_admin() {
        return Ok(out);
    }
    let in_scope =
        caller.groups.iter().any(|g| g == &out.scope) || out.scope == caller.private_scope();
    if !in_scope {
        return Err(SovereignError::PolicyDenied(format!(
            "scope '{}' is not visible to '{}'",
            out.scope, caller.user_id
        )));
    }
    if out.clearance_level > caller.max_clearance_level() {
        return Err(SovereignError::PolicyDenied(format!(
            "clearance level {} exceeds '{}' maximum",
            out.clearance_level, caller.user_id
        )));
    }
    let allowed = allowed_labels_for(caller, packs);
    if let Some(label) = out.labels.iter().find(|l| !allowed.contains(l.as_str())) {
        return Err(SovereignError::PolicyDenied(format!(
            "label '{label}' requires a clearance '{}' does not hold",
            caller.user_id
        )));
    }
    Ok(out)
}
