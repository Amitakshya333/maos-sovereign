use crate::ring::fsops::Batch;
use crate::ring::types::{Effect, PlanPins, RingError, RingResult, Taint, TaintLevel, Tier, VPath};

/// Approval tier for a tool call based on effect, taint, and whether the step was planned
/// before content taint entered the run (CONTRACTS C6.1, C6.3, SECURITY S3).
pub fn tier_for(effect: Effect, tool: &str, taint: &[Taint], planned_before_taint: bool) -> Tier {
    let has_content_taint = taint.iter().any(|t| t.level == TaintLevel::Content);

    match effect {
        Effect::Read => {
            if !has_content_taint || planned_before_taint {
                Tier::None
            } else {
                Tier::Safe
            }
        }
        Effect::Artifact => Tier::None,
        Effect::LocalWrite => Tier::Confirm,
        Effect::Send => Tier::Strict,
        Effect::Meta => match tool {
            "undo_last" => {
                if has_content_taint {
                    Tier::Confirm
                } else {
                    Tier::None
                }
            }
            "memory_save" => Tier::Confirm,
            _ => Tier::None,
        },
    }
}

/// Variant of `tier_for` for recipe-driven `memory_save` (`remember` on an untainted run is `none`).
pub fn tier_for_recipe_step(
    effect: Effect,
    tool: &str,
    recipe_id: Option<&str>,
    taint: &[Taint],
    planned_before_taint: bool,
) -> Tier {
    let has_content_taint = taint.iter().any(|t| t.level == TaintLevel::Content);
    if tool == "memory_save" && recipe_id == Some("remember") && !has_content_taint {
        return Tier::None;
    }
    tier_for(effect, tool, taint, planned_before_taint)
}

/// Enforce `plan.pins` on every operation in a planned batch (SECURITY S3 Layer 3).
pub fn check_pins(pins: &PlanPins, batch: &Batch) -> RingResult<()> {
    for planned in &batch.ops {
        if !pins.source_root.is_empty() {
            if let Some(from) = planned.op.from_vpath() {
                if !pins.source_root.iter().any(|p| vpath_matches_pin(from, p)) {
                    return Err(RingError::pin_violation(format!(
                        "source '{from}' is outside pinned source_root"
                    )));
                }
            }
        }

        if !pins.dest_root.is_empty() {
            if let Some(to) = planned.op.to_vpath() {
                if !pins.dest_root.iter().any(|p| vpath_matches_pin(to, p)) {
                    return Err(RingError::pin_violation(format!(
                        "destination '{to}' is outside pinned dest_root"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub fn vpath_matches_pin(vp: &VPath, pin: &str) -> bool {
    let trimmed = pin.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains(":/") {
        let Ok(pin_vp) = VPath::parse_syntax(trimmed) else {
            return false;
        };
        if vp.root() != pin_vp.root() {
            return false;
        }
        let pin_rel = pin_vp.rel();
        if pin_rel.is_empty() {
            return true;
        }
        let vp_rel = vp.rel();
        if cfg!(windows) {
            let vp_low = vp_rel.to_ascii_lowercase();
            let pin_low = pin_rel.to_ascii_lowercase();
            vp_low == pin_low || vp_low.starts_with(&format!("{pin_low}/"))
        } else {
            vp_rel == pin_rel || vp_rel.starts_with(&format!("{pin_rel}/"))
        }
    } else {
        vp.root() == trimmed
    }
}
