//! CW-07 profiler: deterministic source profiles over the 3 fixture sets,
//! checked structurally and against frozen golden files.

#[path = "cw07_support/mod.rs"]
#[allow(dead_code)]
mod support;

use sovereign_vault::profile_files;
use support::*;

fn sorted_files(set: &str) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(fixtures_root().join(set))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
}

fn column_names(cols: &[impl ColumnName]) -> Vec<String> {
    cols.iter().map(|c| c.column_name()).collect()
}

trait ColumnName {
    fn column_name(&self) -> String;
}

impl ColumnName for sovereign_vault::EntityColumn {
    fn column_name(&self) -> String {
        self.column.clone()
    }
}

impl ColumnName for sovereign_vault::NumericColumn {
    fn column_name(&self) -> String {
        self.column.clone()
    }
}

impl ColumnName for sovereign_vault::EventColumn {
    fn column_name(&self) -> String {
        self.column.clone()
    }
}

#[test]
fn manufacturing_profile_finds_timestamp_entity_and_metric_columns() {
    let profile =
        profile_files("src_mfg", "manufacturing", &sorted_files("manufacturing")).unwrap();
    let ts = profile.timestamp_column.as_ref().expect("timestamp column");
    assert_eq!(ts.name, "timestamp");
    assert_eq!(ts.format, "rfc3339_or_iso8601");
    assert_eq!(ts.min_ts, "2026-11-08T00:00:00Z");
    assert_eq!(ts.max_ts, "2026-12-07T18:00:00Z");
    assert_eq!(ts.interval_secs_median, Some(21600));
    assert_eq!(ts.gap_count, 0);

    assert_eq!(column_names(&profile.entity_columns), vec!["machine_id"]);
    assert_eq!(
        column_names(&profile.numeric_columns),
        vec!["cycle_time_s", "head_temp_c", "reject_count"]
    );
    assert_eq!(
        column_names(&profile.event_columns),
        vec!["status", "event"]
    );
    assert_eq!(profile.files_scanned, 4);
    assert_eq!(profile.row_count, 484);

    let units: Vec<(&str, &str)> = profile
        .numeric_columns
        .iter()
        .map(|c| (c.column.as_str(), c.parsed_unit.as_str()))
        .collect();
    assert!(units.contains(&("cycle_time_s", "s")));
    assert!(units.contains(&("head_temp_c", "c")));
    assert!(units.contains(&("reject_count", "count")));

    assert_eq!(profile.documents.len(), 2);
    assert!(profile
        .documents
        .iter()
        .any(|d| d.filename == "sop_manufacturing.md" && !d.headings.is_empty()));
}

#[test]
fn cold_chain_profile_finds_timestamp_entity_and_metric_columns() {
    let profile = profile_files("src_cc", "cold_chain", &sorted_files("cold_chain")).unwrap();
    let ts = profile.timestamp_column.as_ref().expect("timestamp column");
    assert_eq!(ts.name, "timestamp");
    assert_eq!(ts.interval_secs_median, Some(21600));
    // The global grid is complete (other trucks cover TRK-04's quiet day);
    // per-entity gaps are CW-09 baseline territory.
    assert_eq!(ts.gap_count, 0);

    assert_eq!(
        column_names(&profile.entity_columns),
        vec!["truck_id", "route_id"]
    );
    assert_eq!(
        column_names(&profile.numeric_columns),
        vec!["cargo_temp_c", "ambient_temp_c", "door_open_mins"]
    );
    assert_eq!(
        column_names(&profile.event_columns),
        vec!["door_state", "event"]
    );
    assert_eq!(profile.files_scanned, 5);
    assert_eq!(profile.row_count, 755);

    let door = profile
        .numeric_columns
        .iter()
        .find(|c| c.column == "door_open_mins")
        .unwrap();
    assert_eq!(door.parsed_unit, "mins");
    assert_eq!(door.max, 47.0);

    // 2 PDFs (no text extractor: empty headings) + 1 markdown doc.
    assert_eq!(profile.documents.len(), 3);
    let pdfs: Vec<_> = profile
        .documents
        .iter()
        .filter(|d| d.media_type == "pdf")
        .collect();
    assert_eq!(pdfs.len(), 2);
    assert!(pdfs.iter().all(|d| d.headings.is_empty()));
}

#[test]
fn retail_profile_finds_timestamp_entity_and_metric_columns() {
    let profile = profile_files("src_ret", "retail", &sorted_files("retail")).unwrap();
    // Primary table is stock_levels (270 rows): daily cadence, no gaps.
    let ts = profile.timestamp_column.as_ref().expect("timestamp column");
    assert_eq!(ts.name, "timestamp");
    assert_eq!(ts.interval_secs_median, Some(86400));
    assert_eq!(ts.gap_count, 0);

    assert_eq!(
        column_names(&profile.entity_columns),
        vec!["store_id", "sku", "invoice_id", "supplier"]
    );
    assert_eq!(
        column_names(&profile.numeric_columns),
        vec![
            "on_hand_units",
            "reorder_point",
            "transactions",
            "sales_inr",
            "returns_count",
            "lines_sum_inr",
            "billed_total_inr",
            "variance_inr",
        ]
    );
    assert!(profile.event_columns.is_empty());
    assert_eq!(profile.files_scanned, 5);
    assert_eq!(profile.row_count, 364);

    let sales = profile
        .numeric_columns
        .iter()
        .find(|c| c.column == "sales_inr")
        .unwrap();
    assert_eq!(sales.parsed_unit, "inr");
    let stock = profile
        .numeric_columns
        .iter()
        .find(|c| c.column == "on_hand_units")
        .unwrap();
    assert_eq!(stock.parsed_unit, "units");
    assert_eq!(stock.min, 0.0);

    assert_eq!(profile.documents.len(), 2);
}

#[test]
fn profile_is_deterministic_across_runs() {
    let files = sorted_files("cold_chain");
    let first = profile_files("src_cc", "cold_chain", &files).unwrap();
    let second = profile_files("src_cc", "cold_chain", &files).unwrap();
    let mut a = serde_json::to_value(&first).unwrap();
    let mut b = serde_json::to_value(&second).unwrap();
    // profiled_at is a wall-clock stamp by design; everything else is frozen.
    a.as_object_mut().unwrap().remove("profiled_at");
    b.as_object_mut().unwrap().remove("profiled_at");
    assert_eq!(a, b);
    assert_eq!(first.schema_hash, second.schema_hash);
    assert_eq!(first.schema_hash.len(), 64);
}

fn check_golden(set: &str, source_id: &str) {
    let profile = profile_files(source_id, set, &sorted_files(set)).unwrap();
    let mut actual = serde_json::to_value(&profile).unwrap();
    actual.as_object_mut().unwrap().remove("profiled_at");
    let golden_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("cw07_{set}.golden.json"));
    let golden: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();
    assert_eq!(actual, golden, "profile drift for {set}");
}

#[test]
fn golden_manufacturing() {
    check_golden("manufacturing", "src_mfg");
}

#[test]
fn golden_cold_chain() {
    check_golden("cold_chain", "src_cc");
}

#[test]
fn golden_retail() {
    check_golden("retail", "src_ret");
}
