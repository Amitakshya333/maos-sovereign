//! CW-09 discovery: deterministic prompt, constrained draft validation and
//! repair, domain persistence, source profiling, and source deletion.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::{
    draft_prompt, load_domain, parse_draft_response, profile_files, profile_source, save_domain,
    validate_domain, SourceProfile,
};
use support::*;

fn demo_csv(dir: &std::path::Path) -> std::path::PathBuf {
    let file = dir.join("telemetry.csv");
    std::fs::write(
        &file,
        "timestamp,unit_id,temp_c,status\n2026-11-08T00:00:00Z,U-01,21.5,ok\n2026-11-08T01:00:00Z,U-01,21.7,ok\n2026-11-08T00:00:00Z,U-02,22.1,ok\n2026-11-08T01:00:00Z,U-02,22.0,ok\n",
    )
    .unwrap();
    file
}

fn demo_profiles(dir: &std::path::Path) -> Vec<SourceProfile> {
    let file = demo_csv(dir);
    vec![profile_files("src_demo", "ops", &[file]).unwrap()]
}

const VALID_DRAFT: &str = r#"version = 1
confirmed = false
org_kind_guess = "test operations"

[glossary]
entity_singular = "unit"

[[entities]]
name = "unit"
plural = "units"
id_column = "unit_id"
sources = ["src_demo"]

[[metrics]]
name = "temperature"
unit = "C"
entity = "unit"
source_column = "temp_c"
good_direction = "band"

[[suggested_coworkers]]
id = "analyst"
role_template = "analyst"
display_name = "Unit Analyst"
persona = "Calm."
greeting = "Ready."
"#;

/// Same profiles always render the same prompt bytes; the prompt carries the
/// profile facts the draft must reference and nothing else.
#[test]
fn draft_prompt_is_deterministic_and_profile_bound() {
    let root = fresh_dir("draft_prompt");
    let profiles = demo_profiles(&root);
    let first = draft_prompt(&profiles);
    let second = draft_prompt(&profiles);
    assert_eq!(first, second);
    assert!(first.contains("src_demo"));
    assert!(first.contains("unit_id"));
    assert!(first.contains("temp_c"));
    let _ = std::fs::remove_dir_all(&root);
}

/// A clean draft validates with no warnings and keeps every entry.
#[test]
fn draft_parse_accepts_valid_toml() {
    let root = fresh_dir("draft_valid");
    let profiles = demo_profiles(&root);
    let (domain, warnings) = parse_draft_response(VALID_DRAFT, &profiles).unwrap();
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(domain.entities.len(), 1);
    assert_eq!(domain.entities[0].id_column, "unit_id");
    assert_eq!(domain.metrics.len(), 1);
    assert_eq!(domain.metrics[0].source_column, "temp_c");
    assert!(!domain.confirmed);
    let _ = std::fs::remove_dir_all(&root);
}

/// Fenced responses with surrounding prose parse like bare TOML.
#[test]
fn draft_parse_accepts_fenced_toml() {
    let root = fresh_dir("draft_fenced");
    let profiles = demo_profiles(&root);
    let fenced = format!("Here is the domain model:\n```toml\n{VALID_DRAFT}```\nDone.");
    let (domain, warnings) = parse_draft_response(&fenced, &profiles).unwrap();
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(domain.entities.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// Unknown columns/sources are dropped with warnings; a bad direction is
/// repaired; valid entries survive.
#[test]
fn draft_parse_repairs_bad_references() {
    let root = fresh_dir("draft_repair");
    let profiles = demo_profiles(&root);
    let draft = VALID_DRAFT
        .replace("source_column = \"temp_c\"", "source_column = \"nope\"")
        + "\n[[metrics]]\nname = \"orphan\"\nunit = \"x\"\nentity = \"ghost\"\nsource_column = \"temp_c\"\ngood_direction = \"sideways\"\n";
    let (domain, warnings) = parse_draft_response(&draft, &profiles).unwrap();
    assert_eq!(domain.entities.len(), 1, "valid entity survives");
    assert!(
        domain.metrics.is_empty(),
        "bad + orphan metrics must be dropped"
    );
    assert!(warnings.len() >= 2, "warnings: {warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("nope")));
    assert!(warnings.iter().any(|w| w.contains("ghost")));
    let _ = std::fs::remove_dir_all(&root);
}

/// A bad direction on an otherwise valid metric is repaired to band.
#[test]
fn draft_parse_repairs_bad_direction() {
    let root = fresh_dir("draft_direction");
    let profiles = demo_profiles(&root);
    let draft = VALID_DRAFT.replace("good_direction = \"band\"", "good_direction = \"sideways\"");
    let (domain, warnings) = parse_draft_response(&draft, &profiles).unwrap();
    assert_eq!(domain.metrics.len(), 1);
    assert_eq!(domain.metrics[0].good_direction, "band");
    assert!(warnings.iter().any(|w| w.contains("sideways")));
    let _ = std::fs::remove_dir_all(&root);
}

/// A fenced JSON draft parses like TOML (same validation applies).
#[test]
fn draft_parse_accepts_fenced_json() {
    let root = fresh_dir("draft_json");
    let profiles = demo_profiles(&root);
    let json = serde_json::json!({
        "version": 1,
        "confirmed": false,
        "org_kind_guess": "test operations",
        "entities": [{"name": "unit", "plural": "units", "id_column": "unit_id", "sources": ["src_demo"]}],
        "metrics": [{"name": "temperature", "unit": "C", "entity": "unit", "source_column": "temp_c", "good_direction": "band"}],
    });
    let fenced = format!(
        "```json\n{}\n```",
        serde_json::to_string_pretty(&json).unwrap()
    );
    let (domain, warnings) = parse_draft_response(&fenced, &profiles).unwrap();
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(domain.entities.len(), 1);
    assert_eq!(domain.metrics.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// Singular shapes (`[events]`, bare-string scopes) are accepted.
#[test]
fn draft_parse_accepts_singular_shapes() {
    let root = fresh_dir("draft_singular");
    let profiles = demo_profiles(&root);
    let draft = VALID_DRAFT.replace("[glossary]", "suggested_scopes = \"ops\"\n\n[glossary]")
        + "\n[events]\nname = \"alarm\"\nsource_column = \"status\"\n";
    let (domain, warnings) = parse_draft_response(&draft, &profiles).unwrap();
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(domain.events.len(), 1);
    assert_eq!(domain.events[0].name, "alarm");
    assert_eq!(domain.suggested_scopes, vec!["ops".to_owned()]);
    let _ = std::fs::remove_dir_all(&root);
}

/// A draft with no surviving entities is rejected, never stored.
#[test]
fn draft_parse_rejects_entity_less_drafts() {
    let root = fresh_dir("draft_reject");
    let profiles = demo_profiles(&root);
    let no_entities = "version = 1\nconfirmed = false\norg_kind_guess = \"x\"\n";
    assert!(parse_draft_response(no_entities, &profiles).is_err());
    assert!(parse_draft_response("not toml at all {{{", &profiles).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

/// Owner-shaped JSON (events as plain strings, per the wizard) validates;
/// unknown columns fail with explicit errors.
#[test]
fn validate_domain_checks_owner_edits() {
    let root = fresh_dir("domain_validate");
    let profiles = demo_profiles(&root);
    let good = serde_json::json!({
        "version": 1,
        "confirmed": false,
        "org_kind_guess": "test operations",
        "entities": [{"name": "unit", "plural": "units", "id_column": "unit_id", "sources": ["src_demo"]}],
        "metrics": [{"name": "temperature", "unit": "C", "entity": "unit", "source_column": "temp_c", "good_direction": "band"}],
        "events": ["door_open"],
    });
    let domain: sovereign_vault::DomainModel = serde_json::from_value(good).unwrap();
    assert!(validate_domain(&domain, &profiles).is_empty());
    let bad = serde_json::json!({
        "version": 1,
        "confirmed": false,
        "entities": [{"name": "unit", "plural": "units", "id_column": "nope", "sources": ["src_demo"]}],
        "metrics": [],
    });
    let domain: sovereign_vault::DomainModel = serde_json::from_value(bad).unwrap();
    let errors = validate_domain(&domain, &profiles);
    assert!(!errors.is_empty());
    assert!(errors.iter().any(|e| e.contains("nope")));
    let _ = std::fs::remove_dir_all(&root);
}

/// domain.toml round-trips; a missing file reads as None.
#[test]
fn domain_save_load_roundtrip() {
    let root = fresh_dir("domain_roundtrip");
    let profiles = demo_profiles(&root);
    let (mut domain, _) = parse_draft_response(VALID_DRAFT, &profiles).unwrap();
    let path = root.join("vault/domain.toml");
    assert!(load_domain(&path).unwrap().is_none());
    domain.confirmed = true;
    domain.confirmed_at = "2026-12-09T00:00:00Z".to_owned();
    save_domain(&path, &domain).unwrap();
    let back = load_domain(&path).unwrap().expect("domain");
    assert_eq!(back.entities.len(), 1);
    assert_eq!(back.metrics[0].source_column, "temp_c");
    assert!(back.confirmed);
    assert_eq!(back.confirmed_at, "2026-12-09T00:00:00Z");
    // Saving again overwrites cleanly (idempotent confirm).
    save_domain(&path, &back).unwrap();
    assert!(load_domain(&path).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&root);
}

/// Profiling a source scans its files and stores the profile.
#[test]
fn profile_source_scans_and_stores() {
    let root = fresh_dir("profile_source");
    let dir = root.join("share");
    std::fs::create_dir_all(&dir).unwrap();
    demo_csv(&dir);
    let (db, _audit) = open_db_audit(&root);
    let caller = admin();
    db.insert_source(&caller, &watched_source("src_demo", &dir, "ops"))
        .unwrap();
    let profile = profile_source(&db, &caller, "src_demo", true).unwrap();
    assert_eq!(profile.source_id, "src_demo");
    assert!(profile.entity_columns.iter().any(|c| c.column == "unit_id"));
    assert!(profile.numeric_columns.iter().any(|c| c.column == "temp_c"));
    assert!(db
        .get_latest_profile(&caller, "src_demo")
        .unwrap()
        .is_some());
    // Invisible sources read as missing.
    let outsider = sovereign_vault::Caller::new(
        "usr_out",
        vec!["other".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(profile_source(&db, &outsider, "src_demo", true).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

/// Deleting a source removes its rows; unknown ids return false; non-admin
/// callers are denied.
#[test]
fn delete_source_removes_rows() {
    let root = fresh_dir("delete_source");
    let dir = root.join("share");
    std::fs::create_dir_all(&dir).unwrap();
    demo_csv(&dir);
    let (db, audit) = open_db_audit(&root);
    let caller = admin();
    db.insert_source(&caller, &watched_source("src_demo", &dir, "ops"))
        .unwrap();
    sovereign_vault::scan_watched_folder_once(
        &db,
        &caller,
        Some(&audit),
        &watched_source("src_demo", &dir, "ops"),
    )
    .unwrap();
    assert!(db.count_series(&caller, "src_demo").unwrap() > 0);
    let outsider = sovereign_vault::Caller::new(
        "usr_out",
        vec!["ops".to_owned()],
        vec!["internal".to_owned()],
    );
    assert!(db.delete_source(&outsider, "src_demo").is_err());
    assert!(db.delete_source(&caller, "src_demo").unwrap());
    assert_eq!(db.count_series(&caller, "src_demo").unwrap(), 0);
    assert_eq!(db.count_records(&caller, "src_demo").unwrap(), 0);
    assert!(db.get_source(&caller, "src_demo").unwrap().is_none());
    assert!(!db.delete_source(&caller, "src_demo").unwrap());
    let _ = std::fs::remove_dir_all(&root);
}
