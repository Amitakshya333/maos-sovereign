use crate::ring::fsops::Batch;
use crate::ring::recipe::Recipe;
use crate::ring::types::{
    Effect, FileOp, OpKind, PlanPins, RingError, RingResult, Taint, TaintLevel, Tier, VPath,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Validate a step added by a model re-plan against active taint (SECURITY S3 Layer 2).
///
/// Model-added `local_write` or `send` steps after `content` taint are refused cleanly
/// without requesting approval; read steps rise to tier `safe`.
pub fn validate_replanned_step(
    effect: Effect,
    tool: &str,
    recipe_id: Option<&str>,
    taint: &[Taint],
) -> RingResult<Tier> {
    let has_content_taint = taint.iter().any(|t| t.level == TaintLevel::Content);
    if has_content_taint
        && (matches!(effect, Effect::LocalWrite | Effect::Send)
            || matches!(tool, "run_cancel" | "run_resume" | "check_back"))
    {
        return Err(RingError::policy_denied(format!(
            "refused model-added '{tool}' step after content taint"
        )));
    }
    Ok(tier_for_recipe_step(effect, tool, recipe_id, taint, false))
}

/// Enforce candidate pins derived after user `set_slots` never widen beyond `baseline`
/// (SECURITY S3). Narrowing within an already-pinned root or retaining baseline pins
/// is allowed; adding another root, parent folder, or unpinned recipient fails with
/// `pin_violation` (`403`).
pub fn ensure_pins_within_baseline(baseline: &PlanPins, candidate: &PlanPins) -> RingResult<()> {
    check_vpath_pins_within_baseline("source_root", &baseline.source_root, &candidate.source_root)?;
    check_vpath_pins_within_baseline("dest_root", &baseline.dest_root, &candidate.dest_root)?;
    if !baseline.recipients.is_empty() {
        for c in &candidate.recipients {
            if !baseline
                .recipients
                .iter()
                .any(|b| b.eq_ignore_ascii_case(c))
            {
                return Err(RingError::pin_violation(format!(
                    "recipient pin '{c}' widens beyond baseline pins"
                )));
            }
        }
    }
    Ok(())
}

fn check_vpath_pins_within_baseline(
    kind: &str,
    baseline: &[String],
    candidate: &[String],
) -> RingResult<()> {
    if baseline.is_empty() {
        return Ok(());
    }
    for c in candidate {
        let matches = if c.contains(":/") {
            let Ok(vp) = VPath::parse_syntax(c) else {
                return Err(RingError::pin_violation(format!(
                    "invalid candidate {kind} pin '{c}'"
                )));
            };
            baseline.iter().any(|b| vpath_matches_pin(&vp, b))
        } else {
            baseline.iter().any(|b| b == c)
        };
        if !matches {
            return Err(RingError::pin_violation(format!(
                "{kind} pin '{c}' widens beyond baseline pins"
            )));
        }
    }
    Ok(())
}

/// Build [`PlanPins`] from all active recipe instances' pinned slots plus loose prompt pins.
pub fn collect_pins_from_slot_maps(
    instances: &[(String, Option<&Recipe>)],
    slots: &BTreeMap<String, BTreeMap<String, Value>>,
    extra_pins: &PlanPins,
) -> PlanPins {
    let mut pins = extra_pins.clone();
    let push_unique = |list: &mut Vec<String>, val: &str| {
        if !val.trim().is_empty() && !list.iter().any(|existing| existing == val) {
            list.push(val.to_owned());
        }
    };

    for (prefix, recipe_opt) in instances {
        let Some(slot_map) = slots.get(prefix) else {
            continue;
        };
        if let Some(recipe) = recipe_opt {
            for (sname, sdef) in &recipe.slots {
                if let Some(pin_kind) = sdef.pin.as_deref() {
                    match (pin_kind, slot_map.get(sname)) {
                        ("source_root", Some(Value::String(s))) => {
                            push_unique(&mut pins.source_root, s);
                        }
                        ("dest_root", Some(Value::String(s))) => {
                            push_unique(&mut pins.dest_root, s);
                        }
                        ("recipient", Some(Value::String(s))) => {
                            push_unique(&mut pins.recipients, s);
                        }
                        ("recipient", Some(Value::Array(arr))) => {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    push_unique(&mut pins.recipients, s);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        } else if let Some(val) = slot_map.get("to") {
            match val {
                Value::String(s) => push_unique(&mut pins.recipients, s),
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push_unique(&mut pins.recipients, s);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pins
}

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
        Effect::LocalWrite => {
            if tool == "telemetry_record" && !has_content_taint {
                Tier::Safe
            } else {
                Tier::Confirm
            }
        }
        Effect::Send => Tier::Strict,
        Effect::Meta => match tool {
            "undo_last" => {
                if has_content_taint {
                    Tier::Confirm
                } else {
                    Tier::None
                }
            }
            "memory_save" | "routine_create" | "run_cancel" | "run_resume" => Tier::Confirm,
            "check_back" => {
                if has_content_taint {
                    Tier::Confirm
                } else {
                    Tier::None
                }
            }
            "telemetry_record" => {
                if has_content_taint {
                    Tier::Confirm
                } else {
                    Tier::Safe
                }
            }
            "ask_agent" => {
                if has_content_taint && !planned_before_taint {
                    Tier::Safe
                } else {
                    Tier::None
                }
            }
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

/// Check only the destination pin of a single planned [`FileOp`], allowing `Mkdir` of
/// ancestor directories required to reach a nested `dest_root` pin.
pub fn check_op_dest_pin(pins: &PlanPins, op: &FileOp) -> RingResult<()> {
    if pins.dest_root.is_empty() {
        return Ok(());
    }
    let Some(to) = op.to_vpath() else {
        return Ok(());
    };
    let allowed = pins.dest_root.iter().any(|p| vpath_matches_pin(to, p))
        || (op.kind() == OpKind::Mkdir
            && pins
                .dest_root
                .iter()
                .any(|p| vpath_is_ancestor_of_pin(to, p)));
    if !allowed {
        return Err(RingError::pin_violation(format!(
            "destination '{to}' is outside pinned dest_root"
        )));
    }
    Ok(())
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
        check_op_dest_pin(pins, &planned.op)?;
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

fn vpath_is_ancestor_of_pin(vp: &VPath, pin: &str) -> bool {
    let trimmed = pin.trim();
    if !trimmed.contains(":/") {
        return false;
    }
    let Ok(pin_vp) = VPath::parse_syntax(trimmed) else {
        return false;
    };
    if vp.root() != pin_vp.root() || vp.rel().is_empty() {
        return false;
    }
    let vp_rel = vp.rel();
    let pin_rel = pin_vp.rel();
    if cfg!(windows) {
        pin_rel
            .to_ascii_lowercase()
            .starts_with(&format!("{}/", vp_rel.to_ascii_lowercase()))
    } else {
        pin_rel.starts_with(&format!("{vp_rel}/"))
    }
}
