//! Label packs: sensitivity families mapping labels to required clearances (CONTRACTS 4.2).

use crate::caller::{Caller, ClearanceLevel};
use serde::{Deserialize, Serialize};
use sovereign_types::{Result, SovereignError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Regex detector bundled with a pack; a match labels the row with the pack's required clearance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackDetector {
    #[serde(default)]
    pub name: String,
    pub regex: String,
}

/// One sensitivity family (CONTRACTS 4.2 TOML schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelPack {
    pub id: String,
    #[serde(default)]
    pub description: String,
    pub required_clearance: String,
    pub min_level: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub detectors: Vec<PackDetector>,
}

/// Trim + lowercase a label or clearance token.
pub fn normalize_label(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Built-in packs (generic sensitivity families; no industry content).
pub fn builtin_packs() -> Vec<LabelPack> {
    vec![
        LabelPack {
            id: "pii".into(),
            description: "Personal identifiers".into(),
            required_clearance: "pii".into(),
            min_level: "confidential".into(),
            labels: ["email", "phone", "national_id"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            detectors: vec![
                PackDetector {
                    name: "email_addr".into(),
                    regex: r"(?i)[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}".into(),
                },
                PackDetector {
                    name: "national_id_token".into(),
                    regex: r"(?i)\b(ssn|aadhaar|pan|passport)[-: ]*[A-Z0-9]{4,}".into(),
                },
                PackDetector {
                    name: "phone_token".into(),
                    regex: r"(?i)\b(?:tel|telephone|phone|mobile|fax)[:\s]*\+?[0-9][0-9\s().-]{6,}[0-9]"
                        .into(),
                },
            ],
        },
        LabelPack {
            id: "finance".into(),
            description: "Financial records".into(),
            required_clearance: "finance".into(),
            min_level: "confidential".into(),
            labels: ["invoice", "payment", "budget", "payroll"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            detectors: vec![PackDetector {
                name: "invoice_ref".into(),
                regex: r"(?i)\binvoice\s*(?:no|#|number)\b\.?[:\s]*[A-Z0-9][A-Z0-9-]*".into(),
            }],
        },
        LabelPack {
            id: "hr".into(),
            description: "Personnel records".into(),
            required_clearance: "hr".into(),
            min_level: "confidential".into(),
            labels: ["employee_record", "performance_review", "compensation"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            detectors: vec![],
        },
        LabelPack {
            id: "health".into(),
            description: "Health records".into(),
            required_clearance: "health".into(),
            min_level: "confidential".into(),
            labels: ["diagnosis", "prescription", "health_record"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            detectors: vec![],
        },
        LabelPack {
            id: "export-control".into(),
            description: "Export-controlled records".into(),
            required_clearance: "export-control".into(),
            min_level: "restricted".into(),
            labels: ["export_controlled", "deemed_export"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            detectors: vec![],
        },
    ]
}

/// Validate + normalize one pack (id, clearance, labels, level, detector regexes).
fn validated_pack(mut pack: LabelPack, origin: &str) -> Result<LabelPack> {
    pack.id = normalize_label(&pack.id);
    if pack.id.is_empty() {
        return Err(SovereignError::InvalidInput(format!(
            "label pack from {origin} has an empty id"
        )));
    }
    pack.required_clearance = normalize_label(&pack.required_clearance);
    if pack.required_clearance.is_empty() {
        return Err(SovereignError::InvalidInput(format!(
            "label pack '{}' has an empty required_clearance",
            pack.id
        )));
    }
    pack.min_level = normalize_label(&pack.min_level);
    if ClearanceLevel::parse(&pack.min_level).is_none() {
        return Err(SovereignError::InvalidInput(format!(
            "label pack '{}' has invalid min_level '{}'",
            pack.id, pack.min_level
        )));
    }
    pack.labels = pack
        .labels
        .iter()
        .map(|l| normalize_label(l))
        .filter(|l| !l.is_empty())
        .collect();
    if pack.labels.is_empty() {
        return Err(SovereignError::InvalidInput(format!(
            "label pack '{}' needs at least one label",
            pack.id
        )));
    }
    for detector in &pack.detectors {
        regex::Regex::new(&detector.regex).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "label pack '{}' detector '{}' has invalid regex: {e}",
                pack.id, detector.name
            ))
        })?;
    }
    pack.description = pack.description.trim().to_owned();
    Ok(pack)
}

/// Load packs: builtins overlaid by `<dir>/*.toml` (by id), optionally
/// restricted to `enabled` (empty means all).
pub fn load_label_packs(dir: &Path, enabled: &[String]) -> Result<Vec<LabelPack>> {
    let mut merged: BTreeMap<String, LabelPack> = BTreeMap::new();
    for pack in builtin_packs() {
        let pack = validated_pack(pack, "builtin")?;
        merged.insert(pack.id.clone(), pack);
    }
    if dir.is_dir() {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| {
                SovereignError::Io(format!("failed to read label packs '{}': {e}", dir.display()))
            })?
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| {
                SovereignError::Io(format!("failed to read label packs '{}': {e}", dir.display()))
            })?;
        files.sort_by_key(|entry| entry.file_name());
        for entry in files {
            let path = entry.path();
            let is_toml = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
            if !is_toml {
                continue;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to read label pack '{}': {e}",
                    path.display()
                ))
            })?;
            let pack: LabelPack = toml::from_str(&text).map_err(|e| {
                SovereignError::InvalidInput(format!(
                    "invalid label pack '{}': {e}",
                    path.display()
                ))
            })?;
            let pack = validated_pack(pack, &path.display().to_string())?;
            merged.insert(pack.id.clone(), pack);
        }
    }
    let enabled_norm: BTreeSet<String> = enabled.iter().map(|e| normalize_label(e)).collect();
    let mut out: Vec<LabelPack> = merged.into_values().collect();
    if !enabled_norm.is_empty() {
        out.retain(|pack| enabled_norm.contains(&pack.id));
    }
    Ok(out)
}

/// Labels the caller may see: pack labels whose pack clearance they hold, plus
/// same-name clearances for labels no pack defines (fail-closed rule).
pub fn allowed_labels_for(caller: &Caller, packs: &[LabelPack]) -> BTreeSet<String> {
    let mut defined: BTreeMap<&str, &str> = BTreeMap::new();
    for pack in packs {
        for label in &pack.labels {
            defined.insert(label.as_str(), pack.required_clearance.as_str());
        }
    }
    let mut allowed = BTreeSet::new();
    for (label, required) in &defined {
        if caller.clearances.iter().any(|c| c.as_str() == *required) {
            allowed.insert((*label).to_owned());
        }
    }
    for clearance in &caller.clearances {
        if !defined.contains_key(clearance.as_str()) {
            allowed.insert(clearance.clone());
        }
    }
    allowed
}

/// Highest pack minimum level across `labels` (internal when no pack defines them).
pub fn min_level_for_labels(labels: &[String], packs: &[LabelPack]) -> ClearanceLevel {
    let mut level = ClearanceLevel::INTERNAL;
    for pack in packs {
        if pack.labels.iter().any(|l| labels.iter().any(|x| x == l)) {
            if let Some(min) = ClearanceLevel::parse(&pack.min_level) {
                level = level.max(min);
            }
        }
    }
    level
}

/// Run pack detectors over text; each matching pack contributes its required clearance as a label.
pub fn detect_labels(text: &str, packs: &[LabelPack]) -> Vec<String> {
    let mut hits = BTreeSet::new();
    for pack in packs {
        for detector in &pack.detectors {
            let matched = regex::Regex::new(&detector.regex).is_ok_and(|re| re.is_match(text));
            if matched {
                hits.insert(pack.required_clearance.clone());
            }
        }
    }
    hits.into_iter().collect()
}
