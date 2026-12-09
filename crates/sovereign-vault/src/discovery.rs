//! Discovery steps 2-4 (PLAN P5.3): constrained domain drafts from
//! deterministic profiles, owner-confirm gating, and domain persistence.
//! The LLM sees profiles only; every column reference validates against
//! them, and nothing goes live until the owner confirms.

use serde::{Deserialize, Serialize};
use sovereign_types::{Result, SovereignError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One confirmed entity kind: name + identity column + owning sources.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DomainEntity {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub plural: String,
    #[serde(default)]
    pub id_column: String,
    #[serde(default)]
    pub sources: Vec<String>,
}

/// One tracked metric: unit + owning entity + source column.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DomainMetric {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub entity: String,
    #[serde(default)]
    pub source_column: String,
    #[serde(default)]
    pub good_direction: String,
}

/// One event of interest. Accepts a bare name (wizard JSON) or the full
/// table (domain.toml); always serializes as the full table.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DomainEvent {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source_column: String,
    #[serde(default)]
    pub description: String,
}

impl<'de> Deserialize<'de> for DomainEvent {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Name(String),
            Full {
                #[serde(default)]
                name: String,
                #[serde(default)]
                source_column: String,
                #[serde(default)]
                description: String,
            },
        }
        match Helper::deserialize(deserializer)? {
            Helper::Name(name) => Ok(Self {
                name,
                source_column: String::new(),
                description: String::new(),
            }),
            Helper::Full {
                name,
                source_column,
                description,
            } => Ok(Self {
                name,
                source_column,
                description,
            }),
        }
    }
}

/// One suggested coworker role (provisioned on confirm).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SuggestedCoworker {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub role_template: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub persona: String,
    #[serde(default)]
    pub greeting: String,
}

/// One suggested routine sentence (owned by the routines engine later).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SuggestedRoutine {
    #[serde(default)]
    pub title_sentence: String,
    #[serde(default)]
    pub trigger_kind: String,
    #[serde(default)]
    pub schedule: String,
    #[serde(default)]
    pub recipe_id: String,
    #[serde(default)]
    pub mode: String,
}

fn default_version() -> u32 {
    1
}

/// Accept a single table or an array of tables (models often emit `[events]`
/// for one event instead of `[[events]]`).
fn de_vec_or_one<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany<T> {
        One(T),
        Many(Vec<T>),
    }
    match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(value) => Ok(vec![value]),
        OneOrMany::Many(values) => Ok(values),
    }
}

/// Accept a bare string or a string array.
fn de_string_list<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(value) => Ok(vec![value]),
        OneOrMany::Many(values) => Ok(values),
    }
}

/// Workspace domain model: the JSON API shape and the `domain.toml` file
/// share this struct (CONTRACTS 3.2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DomainModel {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub confirmed_at: String,
    #[serde(default)]
    pub org_kind_guess: Option<String>,
    #[serde(default)]
    pub glossary: BTreeMap<String, String>,
    #[serde(default)]
    pub entities: Vec<DomainEntity>,
    #[serde(default)]
    pub metrics: Vec<DomainMetric>,
    #[serde(default, deserialize_with = "de_vec_or_one")]
    pub events: Vec<DomainEvent>,
    #[serde(default, deserialize_with = "de_string_list")]
    pub suggested_scopes: Vec<String>,
    #[serde(default)]
    pub suggested_coworkers: Vec<SuggestedCoworker>,
    #[serde(default)]
    pub suggested_routines: Vec<SuggestedRoutine>,
}

/// Deterministic draft prompt: fixed template plus the profiles (sorted by
/// source). Same profiles always render the same bytes.
pub fn draft_prompt(profiles: &[crate::SourceProfile]) -> String {
    let mut ordered: Vec<&crate::SourceProfile> = profiles.iter().collect();
    ordered.sort_by(|a, b| a.source_id.cmp(&b.source_id));
    let mut out = String::from(
        "You draft a workspace domain model from deterministic source profiles.\n\
         Rules: every id_column, source_column, and sources entry MUST name a column or source_id\n\
         from the profiles below; never invent names. Respond with exactly one ```toml block and\n\
         nothing else. Format: one key = value pair per line, never split a string across lines,\n\
         values are short phrases, never sentences. Use only these sections and keys: version,\n\
         confirmed, org_kind_guess, [glossary], [[entities]] with name/plural/id_column/sources,\n\
         [[metrics]] with name/unit/entity/source_column/good_direction (lower, higher, or band),\n\
         [[events]] with name/source_column/description, suggested_scopes, [[suggested_coworkers]]\n\
         with id/role_template/display_name/persona/greeting, [[suggested_routines]] with\n\
         title_sentence/trigger_kind/schedule/recipe_id/mode. Arrays of tables use [[double\n\
         brackets]]; string lists look like [\"a\", \"b\"].\n",
    );
    if let Some(first) = ordered.first() {
        let entity_col = first
            .entity_columns
            .first()
            .map(|c| c.column.as_str())
            .unwrap_or("id_column_here");
        let metric_col = first
            .numeric_columns
            .first()
            .map(|c| c.column.as_str())
            .unwrap_or("metric_column_here");
        out.push_str(&format!(
            "\nFORMAT EXAMPLE (copy this shape with real profile names):\n\
             ```toml\n\
             version = 1\n\
             confirmed = false\n\
             org_kind_guess = \"example operations\"\n\
             [glossary]\n\
             entity_singular = \"item\"\n\
             [[entities]]\n\
             name = \"item\"\n\
             plural = \"items\"\n\
             id_column = \"{entity_col}\"\n\
             sources = [\"{sid}\"]\n\
             [[metrics]]\n\
             name = \"{metric_col}\"\n\
             unit = \"\"\n\
             entity = \"item\"\n\
             source_column = \"{metric_col}\"\n\
             good_direction = \"band\"\n\
             ```\n",
            sid = first.source_id,
        ));
    }
    for profile in &ordered {
        out.push_str(&format!(
            "\nSOURCE {} (scope {}, {} rows in {} files):\n",
            profile.source_id, profile.scope, profile.row_count, profile.files_scanned
        ));
        out.push_str(&format!(
            "- timestamp column: {}\n",
            profile
                .timestamp_column
                .as_ref()
                .map(|t| t.name.as_str())
                .unwrap_or("none")
        ));
        out.push_str(&format!(
            "- entity columns: {}\n",
            join_names(profile.entity_columns.iter().map(|c| c.column.as_str()))
        ));
        out.push_str(&format!(
            "- numeric columns: {}\n",
            join_names(profile.numeric_columns.iter().map(|c| c.column.as_str()))
        ));
        out.push_str(&format!(
            "- event columns: {}\n",
            join_names(profile.event_columns.iter().map(|c| c.column.as_str()))
        ));
    }
    out.push_str("\nPROFILES (full JSON, read-only facts):\n");
    out.push_str(&serde_json::to_string_pretty(&ordered).unwrap_or_default());
    out.push('\n');
    out
}

fn join_names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let joined: Vec<&str> = names.collect();
    if joined.is_empty() {
        "none".to_owned()
    } else {
        joined.join(", ")
    }
}

/// Parse one constrained draft response: extract the TOML (fenced or bare,
/// JSON accepted as a fallback), validate every reference against the
/// profiles, repair what is repairable, and reject drafts with no surviving
/// entities.
pub fn parse_draft_response(
    text: &str,
    profiles: &[crate::SourceProfile],
) -> Result<(DomainModel, Vec<String>)> {
    let block = extract_draft_block(text)?;
    let mut model: DomainModel = toml::from_str(&block)
        .or_else(|_| serde_json::from_str(&block))
        .map_err(|_| SovereignError::InvalidInput("draft is neither valid TOML nor JSON".into()))?;
    let mut warnings = Vec::new();
    repair_draft(&mut model, profiles, &mut warnings);
    if model.entities.is_empty() {
        return Err(SovereignError::InvalidInput(
            "draft names no valid entities; refusing to store".into(),
        ));
    }
    Ok((model, warnings))
}

/// Strict owner-edit validation for confirm: no repair, errors on every bad
/// reference (empty means valid).
pub fn validate_domain(domain: &DomainModel, profiles: &[crate::SourceProfile]) -> Vec<String> {
    let known_sources: BTreeSet<&str> = profiles.iter().map(|p| p.source_id.as_str()).collect();
    let known_columns = known_column_names(profiles);
    let mut errors = Vec::new();
    if domain.entities.is_empty() {
        errors.push("domain names no entities".to_owned());
    }
    let entity_names: BTreeSet<&str> = domain.entities.iter().map(|e| e.name.as_str()).collect();
    for entity in &domain.entities {
        if entity.name.trim().is_empty() {
            errors.push("entity with an empty name".to_owned());
        }
        if !known_columns.contains(entity.id_column.as_str()) {
            errors.push(format!(
                "entity '{}' references unknown id_column '{}'",
                entity.name, entity.id_column
            ));
        }
        if entity.sources.is_empty() {
            errors.push(format!("entity '{}' lists no sources", entity.name));
        }
        for source in &entity.sources {
            if !known_sources.contains(source.as_str()) {
                errors.push(format!(
                    "entity '{}' references unknown source '{source}'",
                    entity.name
                ));
            }
        }
    }
    for metric in &domain.metrics {
        if metric.name.trim().is_empty() {
            errors.push("metric with an empty name".to_owned());
        }
        if !known_columns.contains(metric.source_column.as_str()) {
            errors.push(format!(
                "metric '{}' references unknown source_column '{}'",
                metric.name, metric.source_column
            ));
        }
        if !entity_names.contains(metric.entity.as_str()) {
            errors.push(format!(
                "metric '{}' references unknown entity '{}'",
                metric.name, metric.entity
            ));
        }
        if !matches!(metric.good_direction.as_str(), "lower" | "higher" | "band") {
            errors.push(format!(
                "metric '{}' has bad good_direction '{}'",
                metric.name, metric.good_direction
            ));
        }
    }
    for event in &domain.events {
        if event.name.trim().is_empty() {
            errors.push("event with an empty name".to_owned());
        }
        if !event.source_column.is_empty() && !known_columns.contains(event.source_column.as_str())
        {
            errors.push(format!(
                "event '{}' references unknown source_column '{}'",
                event.name, event.source_column
            ));
        }
    }
    errors
}

/// Current UTC timestamp in RFC 3339 form (confirm stamps).
pub fn utc_now_stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Load the confirmed domain, if any.
pub fn load_domain(path: &Path) -> Result<Option<DomainModel>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| SovereignError::Io(format!("failed reading '{}': {e}", path.display())))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| SovereignError::InvalidInput(format!("domain file is not valid TOML: {e}")))
}

/// Persist the domain atomically (tmp file + rename).
pub fn save_domain(path: &Path, domain: &DomainModel) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                SovereignError::Io(format!("failed creating '{}': {e}", parent.display()))
            })?;
        }
    }
    let text = toml::to_string_pretty(domain)
        .map_err(|e| SovereignError::Internal(format!("failed encoding domain: {e}")))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)
        .map_err(|e| SovereignError::Io(format!("failed writing '{}': {e}", tmp.display())))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| SovereignError::Io(format!("failed moving '{}': {e}", path.display())))?;
    Ok(())
}

/// Profile one visible source over its files (unknown/invisible sources are
/// an error); optionally store the profile for status counts.
pub fn profile_source(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    source_id: &str,
    store: bool,
) -> Result<crate::SourceProfile> {
    let row = db
        .get_source(caller, source_id)?
        .ok_or_else(|| SovereignError::InvalidInput(format!("unknown source '{source_id}'")))?;
    let mut files = Vec::new();
    let mut stack = vec![PathBuf::from(&row.location)];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| SovereignError::Io(format!("failed listing '{}': {e}", dir.display())))?;
        let mut names: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .collect();
        names.sort();
        for path in names {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            let file_type = std::fs::symlink_metadata(&path).map_err(|e| {
                SovereignError::Io(format!("failed to stat '{}': {e}", path.display()))
            })?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if name == "done" {
                    continue;
                }
                stack.push(path);
                continue;
            }
            files.push(path);
        }
    }
    let profile = crate::profile_files(&row.source_id, &row.scope, &files)?;
    if store {
        let json = serde_json::to_string(&profile)
            .map_err(|e| SovereignError::Internal(format!("failed encoding profile: {e}")))?;
        db.store_profile(caller, &row.source_id, &json, &profile.schema_hash)?;
    }
    Ok(profile)
}

fn extract_draft_block(text: &str) -> Result<String> {
    for fence in ["```toml", "```json"] {
        if let Some(start) = text.find(fence) {
            let after = &text[start + fence.len()..];
            match after.find("```") {
                Some(end) => return Ok(after[..end].trim().to_owned()),
                None => {
                    return Err(SovereignError::InvalidInput(format!(
                        "draft has an unterminated {fence} block"
                    )))
                }
            }
        }
    }
    if let Some(start) = text.find("```") {
        let after = &text[start + "```".len()..];
        if let Some(end) = after.find("```") {
            return Ok(after[..end].trim().to_owned());
        }
    }
    Ok(text.trim().to_owned())
}

/// Repair pass: drop invalid references with warnings, fix directions and
/// the confirmed flag, keep everything valid.
fn repair_draft(
    model: &mut DomainModel,
    profiles: &[crate::SourceProfile],
    warnings: &mut Vec<String>,
) {
    let known_sources: BTreeSet<&str> = profiles.iter().map(|p| p.source_id.as_str()).collect();
    let known_columns = known_column_names(profiles);
    if model.confirmed {
        warnings.push("draft confirmed flag cleared; only the owner confirms".to_owned());
        model.confirmed = false;
        model.confirmed_at.clear();
    }
    let mut entities = Vec::new();
    for entity in model.entities.drain(..) {
        if entity.name.trim().is_empty() {
            warnings.push("dropped entity with an empty name".to_owned());
            continue;
        }
        if !known_columns.contains(entity.id_column.as_str()) {
            warnings.push(format!(
                "dropped entity '{}': unknown id_column '{}'",
                entity.name, entity.id_column
            ));
            continue;
        }
        if entity.sources.is_empty()
            || entity
                .sources
                .iter()
                .any(|s| !known_sources.contains(s.as_str()))
        {
            warnings.push(format!(
                "dropped entity '{}': unknown or missing sources",
                entity.name
            ));
            continue;
        }
        entities.push(entity);
    }
    let entity_names: BTreeSet<&str> = entities.iter().map(|e| e.name.as_str()).collect();
    let mut metrics = Vec::new();
    for mut metric in model.metrics.drain(..) {
        if metric.name.trim().is_empty() {
            warnings.push("dropped metric with an empty name".to_owned());
            continue;
        }
        if !known_columns.contains(metric.source_column.as_str()) {
            warnings.push(format!(
                "dropped metric '{}': unknown source_column '{}'",
                metric.name, metric.source_column
            ));
            continue;
        }
        if !entity_names.contains(metric.entity.as_str()) {
            warnings.push(format!(
                "dropped metric '{}': unknown entity '{}'",
                metric.name, metric.entity
            ));
            continue;
        }
        if !matches!(metric.good_direction.as_str(), "lower" | "higher" | "band") {
            warnings.push(format!(
                "metric '{}': bad good_direction '{}', repaired to band",
                metric.name, metric.good_direction
            ));
            metric.good_direction = "band".to_owned();
        }
        metrics.push(metric);
    }
    model.entities = entities;
    model.metrics = metrics;
    for event in model.events.iter_mut() {
        if event.name.trim().is_empty() {
            warnings.push("dropped event with an empty name".to_owned());
        }
        if !event.source_column.is_empty() && !known_columns.contains(event.source_column.as_str())
        {
            warnings.push(format!(
                "event '{}': unknown source_column '{}' cleared",
                event.name, event.source_column
            ));
            event.source_column.clear();
        }
    }
    model.events.retain(|e| !e.name.trim().is_empty());
    let coworkers = model.suggested_coworkers.len();
    model
        .suggested_coworkers
        .retain(|c| !c.id.trim().is_empty());
    if model.suggested_coworkers.len() != coworkers {
        warnings.push("dropped coworkers with an empty id".to_owned());
    }
    let routines = model.suggested_routines.len();
    model
        .suggested_routines
        .retain(|r| !r.title_sentence.trim().is_empty());
    if model.suggested_routines.len() != routines {
        warnings.push("dropped routines with an empty title".to_owned());
    }
}

fn known_column_names(profiles: &[crate::SourceProfile]) -> BTreeSet<&str> {
    let mut out = BTreeSet::new();
    for profile in profiles {
        if let Some(ts) = profile.timestamp_column.as_ref() {
            out.insert(ts.name.as_str());
        }
        for column in profile.entity_columns.iter() {
            out.insert(column.column.as_str());
        }
        for column in profile.numeric_columns.iter() {
            out.insert(column.column.as_str());
        }
        for column in profile.event_columns.iter() {
            out.insert(column.column.as_str());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_accepts_name_or_table() {
        let bare: DomainEvent = serde_json::from_value(serde_json::json!("door_open")).unwrap();
        assert_eq!(bare.name, "door_open");
        assert!(bare.source_column.is_empty());
        let full: DomainEvent = serde_json::from_value(
            serde_json::json!({"name": "door_open", "source_column": "door_state"}),
        )
        .unwrap();
        assert_eq!(full.source_column, "door_state");
        // Always serializes as the full table.
        let text = serde_json::to_string(&bare).unwrap();
        assert!(text.contains("source_column"));
    }
}
