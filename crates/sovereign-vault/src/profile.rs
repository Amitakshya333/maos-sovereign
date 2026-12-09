//! Deterministic source profiler (PLAN P5.3 step 1, CONTRACTS 3.1). Zero LLM.
//!
//! [`profile_files`] pools every supported file of one source into a single
//! [`SourceProfile`]: the primary table (most rows) supplies the timestamp
//! column, while entity/metric/event columns union across files in
//! primary-first, filename-sorted order. Column roles follow fixed generic
//! rules (timestamps parse, numerics coerce, identity-token or low-cardinality
//! strings are entities, state-token strings are events);
//! nothing here names any industry, column, or fixture.

use crate::tables::{
    media_type_for_path, normalize_ts, parse_unit_from_header, read_table, ts_format_tag, Cell,
    MediaType, Table,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Schema version stamped on every profile (CONTRACTS 3.1).
pub const PROFILE_SCHEMA_VERSION: u32 = 1;

/// String columns with more distinct values than this are free text (skipped).
pub const MAX_CARDINALITY: usize = 1024;

/// Cap on retained event values / sample values / headings (deterministic).
pub const MAX_EVENT_VALUES: usize = 500;
pub const MAX_SAMPLE_VALUES: usize = 8;
pub const MAX_HEADINGS: usize = 20;

/// Interval ratios above this median multiple count as gaps. Gaps are measured
/// on the global distinct-timestamp grid ("did the source stop sending
/// anything"); per-entity quiet spans are CW-09 baseline territory.
pub const GAP_MEDIAN_MULTIPLE: i64 = 3;

#[derive(Debug, Clone, Serialize)]
pub struct TsColumn {
    pub name: String,
    pub format: String,
    pub min_ts: String,
    pub max_ts: String,
    pub interval_secs_median: Option<i64>,
    pub gap_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntityColumn {
    pub column: String,
    pub cardinality: usize,
    pub null_count: usize,
    pub sample_values: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NumericColumn {
    pub column: String,
    pub parsed_unit: String,
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
    pub null_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventColumn {
    pub column: String,
    pub cardinality: usize,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocEntry {
    pub filename: String,
    pub media_type: String,
    pub headings: Vec<String>,
}

/// Deterministic source profile (field order matches CONTRACTS 3.1).
#[derive(Debug, Clone, Serialize)]
pub struct SourceProfile {
    pub schema_version: u32,
    pub source_id: String,
    pub scope: String,
    pub schema_hash: String,
    pub profiled_at: String,
    pub files_scanned: usize,
    pub row_count: usize,
    pub timestamp_column: Option<TsColumn>,
    pub entity_columns: Vec<EntityColumn>,
    pub numeric_columns: Vec<NumericColumn>,
    pub event_columns: Vec<EventColumn>,
    pub documents: Vec<DocEntry>,
}

/// Per-table layout reused by ingest (same classification rules, one table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableLayout {
    pub ts_column: Option<String>,
    pub entity_columns: Vec<String>,
    pub numeric_columns: Vec<String>,
}

/// Classify one table's columns (timestamp/entity/numeric roles).
pub fn classify_table(table: &Table) -> TableLayout {
    let mut ts_candidates: Vec<(String, usize)> = Vec::new();
    for (idx, name) in table.columns.iter().enumerate() {
        let values: Vec<String> = table.rows.iter().filter_map(|r| r[idx].display()).collect();
        if !values.is_empty() && values.iter().all(|v| normalize_ts(v).is_some()) {
            ts_candidates.push((name.clone(), values.len()));
        }
    }
    // Most values wins; ties break by column position (stable sort keeps it).
    ts_candidates.sort_by_key(|b| std::cmp::Reverse(b.1));
    let ts_column = ts_candidates.first().map(|(name, _)| name.clone());

    let mut entity_columns = Vec::new();
    let mut numeric_columns = Vec::new();
    for (idx, name) in table.columns.iter().enumerate() {
        if ts_column.as_deref() == Some(name.as_str()) {
            continue;
        }
        let values: Vec<String> = table.rows.iter().filter_map(|r| r[idx].display()).collect();
        if values.is_empty() || values.iter().all(|v| normalize_ts(v).is_some()) {
            continue;
        }
        let distinct = distinct_count(&values);
        if is_entity_name(name) {
            // Identity by name: even a single-row file keys by its id column.
            if distinct <= MAX_CARDINALITY {
                entity_columns.push(name.clone());
            }
        } else if values
            .iter()
            .all(|v| sovereign_safety::numeric::parse_numeric(v).is_ok())
        {
            numeric_columns.push(name.clone());
        } else if distinct != 1 && distinct <= MAX_CARDINALITY && !is_event_name(name) {
            entity_columns.push(name.clone());
        }
    }
    TableLayout {
        ts_column,
        entity_columns,
        numeric_columns,
    }
}

/// `snake_case` tokens of a column name (lowercased).
fn name_tokens(name: &str) -> Vec<String> {
    name.split(['_', '-'])
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Identity-token columns are entity dimensions even when numeric.
fn is_entity_name(name: &str) -> bool {
    name_tokens(name)
        .iter()
        .any(|t| matches!(t.as_str(), "id" | "ids" | "key" | "keys" | "code" | "codes"))
}

/// State-like columns are events, never entities.
fn is_event_name(name: &str) -> bool {
    name_tokens(name).iter().any(|t| {
        matches!(
            t.as_str(),
            "status" | "state" | "event" | "events" | "mode" | "type" | "kind"
        )
    })
}

fn distinct_count(values: &[String]) -> usize {
    values.iter().collect::<BTreeSet<_>>().len()
}

/// Pooled per-column observations across a source's tables.
struct PooledColumn {
    texts: Vec<String>,
    nums: Vec<f64>,
    null_count: usize,
}

impl PooledColumn {
    fn new() -> Self {
        Self {
            texts: Vec::new(),
            nums: Vec::new(),
            null_count: 0,
        }
    }
}

/// Profile every supported file under `files` into one deterministic profile.
/// Unsupported files are skipped; input order is normalized by filename.
pub fn profile_files(source_id: &str, scope: &str, files: &[PathBuf]) -> Result<SourceProfile> {
    let mut names: Vec<PathBuf> = files.to_vec();
    names.sort_by_key(|a| file_name(a));

    let mut tables: Vec<(String, MediaType, Table)> = Vec::new();
    let mut documents: Vec<DocEntry> = Vec::new();
    for path in &names {
        let Some(media) = media_type_for_path(path) else {
            continue;
        };
        if media.is_tabular() {
            tables.push((file_name(path), media, read_table(path, media)?));
        } else {
            documents.push(DocEntry {
                filename: file_name(path),
                media_type: media.as_str().to_owned(),
                headings: document_headings(path, media)?,
            });
        }
    }
    documents.sort_by(|a, b| a.filename.cmp(&b.filename));

    // Primary table (most rows, filename tie-break) supplies the timestamp column.
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by(|&a, &b| {
        tables[b]
            .2
            .rows
            .len()
            .cmp(&tables[a].2.rows.len())
            .then_with(|| tables[a].0.cmp(&tables[b].0))
    });
    let primary_layout = order.first().map(|&i| classify_table(&tables[i].2));
    let primary_ts = primary_layout
        .as_ref()
        .and_then(|layout| layout.ts_column.clone());

    let mut pooled: BTreeMap<String, PooledColumn> = BTreeMap::new();
    let mut first_seen: Vec<String> = Vec::new();
    let mut row_count = 0;
    for &i in &order {
        let table = &tables[i].2;
        row_count += table.rows.len();
        for (idx, name) in table.columns.iter().enumerate() {
            let entry = pooled.entry(name.clone()).or_insert_with(|| {
                first_seen.push(name.clone());
                PooledColumn::new()
            });
            for row in &table.rows {
                match &row[idx] {
                    Cell::Null => entry.null_count += 1,
                    Cell::Num(v) if v.is_finite() => {
                        entry.nums.push(*v);
                        if let Some(text) = row[idx].display() {
                            entry.texts.push(text);
                        }
                    }
                    other => {
                        if let Some(num) = other.coerced_num() {
                            entry.nums.push(num);
                        }
                        if let Some(text) = other.display() {
                            entry.texts.push(text);
                        } else {
                            entry.null_count += 1;
                        }
                    }
                }
            }
        }
    }

    let timestamp_column = primary_ts.as_ref().and_then(|name| {
        order
            .first()
            .and_then(|&i| ts_column_stats(name, &tables[i].2))
    });

    let mut entity_columns = Vec::new();
    let mut numeric_columns = Vec::new();
    let mut event_columns = Vec::new();
    for name in &first_seen {
        if primary_ts.as_deref() == Some(name.as_str()) {
            continue;
        }
        let col = &pooled[name];
        if col.texts.is_empty() {
            continue;
        }
        if col.texts.iter().all(|v| normalize_ts(v).is_some()) {
            continue; // Secondary timestamp column: used at ingest, not profiled.
        }
        let distinct: Vec<String> = {
            let mut seen = BTreeSet::new();
            col.texts
                .iter()
                .filter(|v| seen.insert((*v).clone()))
                .cloned()
                .collect()
        };
        if is_entity_name(name) {
            if distinct.len() <= MAX_CARDINALITY {
                entity_columns.push(EntityColumn {
                    column: name.clone(),
                    cardinality: distinct.len(),
                    null_count: col.null_count,
                    sample_values: distinct.into_iter().take(MAX_SAMPLE_VALUES).collect(),
                });
            }
            continue;
        }
        if col.nums.len() == col.texts.len() {
            numeric_columns.push(numeric_stats(name, col));
        } else if distinct.len() > MAX_CARDINALITY {
            continue; // Free text.
        } else if is_event_name(name) || distinct.len() == 1 {
            event_columns.push(EventColumn {
                column: name.clone(),
                cardinality: distinct.len(),
                values: distinct.into_iter().take(MAX_EVENT_VALUES).collect(),
            });
        } else {
            entity_columns.push(EntityColumn {
                column: name.clone(),
                cardinality: distinct.len(),
                null_count: col.null_count,
                sample_values: distinct.into_iter().take(MAX_SAMPLE_VALUES).collect(),
            });
        }
    }

    Ok(SourceProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        source_id: source_id.to_owned(),
        scope: scope.to_owned(),
        schema_hash: schema_hash_for(&names)?,
        profiled_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        files_scanned: tables.len() + documents.len(),
        row_count,
        timestamp_column,
        entity_columns,
        numeric_columns,
        event_columns,
        documents,
    })
}

fn ts_column_stats(name: &str, table: &Table) -> Option<TsColumn> {
    let idx = table.column_index(name)?;
    let mut values: Vec<String> = table
        .rows
        .iter()
        .filter_map(|r| r[idx].display())
        .filter_map(|v| normalize_ts(&v))
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort();
    let min_ts = values.first().cloned().unwrap_or_default();
    let max_ts = values.last().cloned().unwrap_or_default();
    values.dedup();
    let mut stamps: Vec<i64> = values
        .iter()
        .filter_map(|v| {
            chrono::DateTime::parse_from_rfc3339(v)
                .ok()
                .map(|dt| dt.timestamp())
        })
        .collect();
    stamps.sort();
    let (interval_secs_median, gap_count) = if stamps.len() < 2 {
        (None, 0)
    } else {
        let mut diffs: Vec<i64> = stamps.windows(2).map(|w| w[1] - w[0]).collect();
        diffs.sort();
        let median = diffs[(diffs.len() - 1) / 2];
        let gaps = if median > 0 {
            diffs
                .iter()
                .filter(|d| **d > GAP_MEDIAN_MULTIPLE * median)
                .count()
        } else {
            0
        };
        (Some(median), gaps)
    };
    let mut formats: Vec<String> = Vec::new();
    for row in &table.rows {
        if let Some(text) = row[idx].display() {
            let tag = ts_format_tag(&text).to_owned();
            if !formats.contains(&tag) {
                formats.push(tag);
            }
        }
    }
    Some(TsColumn {
        name: name.to_owned(),
        format: formats
            .first()
            .cloned()
            .unwrap_or_else(|| "rfc3339_or_iso8601".into()),
        min_ts,
        max_ts,
        interval_secs_median,
        gap_count,
    })
}

fn numeric_stats(name: &str, col: &PooledColumn) -> NumericColumn {
    let mut sorted = col.nums.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let quantile = |p: f64| {
        let idx = ((p * sorted.len() as f64).ceil() as usize).saturating_sub(1);
        sorted[idx.min(sorted.len().saturating_sub(1))]
    };
    NumericColumn {
        column: name.to_owned(),
        parsed_unit: parse_unit_from_header(name),
        min: sorted[0],
        p50: quantile(0.5),
        p95: quantile(0.95),
        max: sorted[sorted.len() - 1],
        null_count: col.null_count,
    }
}

/// Canonical schema fingerprint over supported files (sorted by filename).
pub fn schema_hash_for(files: &[PathBuf]) -> Result<String> {
    let mut names: Vec<PathBuf> = files.to_vec();
    names.sort_by_key(|a| file_name(a));
    let mut canonical = String::new();
    for path in &names {
        let Some(media) = media_type_for_path(path) else {
            continue;
        };
        canonical.push_str(&file_name(path));
        canonical.push('|');
        canonical.push_str(media.as_str());
        canonical.push('|');
        if media.is_tabular() {
            let table = read_table(path, media)?;
            canonical.push_str(&table.columns.join(","));
        }
        canonical.push(';');
    }
    Ok(hex::encode(Sha256::digest(canonical.as_bytes())))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn document_headings(path: &Path, media: MediaType) -> Result<Vec<String>> {
    if media != MediaType::Md {
        // Text extraction beyond Markdown headings is ingest-pipeline scope;
        // presence and type are still recorded.
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(path)
        .map_err(|e| SovereignError::Io(format!("failed to read document: {e}")))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(extract_md_headings(&text))
}

/// Markdown `#` headings in order (capped).
pub fn extract_md_headings(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if hashes == 0 {
                return None;
            }
            let heading = trimmed[hashes..].trim();
            if heading.is_empty() {
                None
            } else {
                Some(heading.to_owned())
            }
        })
        .take(MAX_HEADINGS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::parse_csv_bytes;

    fn sample_table() -> Table {
        parse_csv_bytes(
            b"recorded_at,entity_id,reading_c,mode\n2026-02-01T00:00:00Z,E-01,20.5,auto\n2026-02-01T01:00:00Z,E-01,21.0,auto\n2026-02-01T02:00:00Z,E-02,19.5,idle\n",
        )
        .unwrap()
    }

    #[test]
    fn table_layout_classifies_generic_columns() {
        let layout = classify_table(&sample_table());
        assert_eq!(layout.ts_column.as_deref(), Some("recorded_at"));
        assert_eq!(layout.entity_columns, vec!["entity_id"]);
        assert_eq!(layout.numeric_columns, vec!["reading_c"]);
    }

    #[test]
    fn pooled_profile_picks_primary_timestamp_and_stats() {
        let dir = std::env::temp_dir().join(format!("sovereign_cw07_prof_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a_events.csv"),
            "seen_at,entity_id,mode\n2026-02-01T00:30:00Z,E-01,auto\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b_readings.csv"),
            "recorded_at,entity_id,reading_c,mode\n2026-02-01T00:00:00Z,E-01,20.5,auto\n2026-02-01T01:00:00Z,E-01,21.0,auto\n2026-02-01T02:00:00Z,E-02,19.5,idle\n",
        )
        .unwrap();
        let files = vec![dir.join("a_events.csv"), dir.join("b_readings.csv")];
        let profile = profile_files("src_unit", "ops", &files).unwrap();
        // Primary table (3 rows) supplies the timestamp column.
        let ts = profile.timestamp_column.unwrap();
        assert_eq!(ts.name, "recorded_at");
        assert_eq!(ts.interval_secs_median, Some(3600));
        assert_eq!(ts.gap_count, 0);
        // Secondary ts column is used at ingest but not profiled.
        assert_eq!(profile.entity_columns.len(), 1);
        assert_eq!(profile.entity_columns[0].column, "entity_id");
        assert_eq!(profile.entity_columns[0].cardinality, 2);
        let numeric = &profile.numeric_columns[0];
        assert_eq!(numeric.column, "reading_c");
        assert_eq!(numeric.min, 19.5);
        assert_eq!(numeric.max, 21.0);
        assert_eq!(profile.row_count, 4);
        assert_eq!(profile.files_scanned, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn id_named_columns_stay_entities_even_when_numeric() {
        let table = parse_csv_bytes(b"recorded_at,sensor_id,reading\n2026-02-01T00:00:00Z,101,1.5\n2026-02-01T01:00:00Z,102,2.5\n").unwrap();
        let layout = classify_table(&table);
        assert_eq!(layout.entity_columns, vec!["sensor_id"]);
        assert_eq!(layout.numeric_columns, vec!["reading"]);
    }

    #[test]
    fn single_row_files_key_by_their_id_column() {
        let table =
            parse_csv_bytes(b"recorded_at,entity_id,reading\n2026-02-01T00:00:00Z,E-01,1.5\n")
                .unwrap();
        let layout = classify_table(&table);
        assert_eq!(layout.entity_columns, vec!["entity_id"]);
    }

    #[test]
    fn markdown_headings_extract_in_order() {
        let headings = extract_md_headings("# Title\n\nBody\n## Sub\n### Deep\n");
        assert_eq!(headings, vec!["Title", "Sub", "Deep"]);
    }

    #[test]
    fn global_grid_gap_counts_intervals_over_triple_median() {
        let dir = std::env::temp_dir().join(format!("sovereign_cw07_gap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Six hourly points on each of 3 days: median 3600, two overnight gaps.
        let mut csv = String::from("recorded_at,entity_id,reading\n");
        for day in [1, 2, 3] {
            for hour in 0..6 {
                csv.push_str(&format!("2026-02-{day:02}T{hour:02}:00:00Z,E-01,1.0\n"));
            }
        }
        std::fs::write(dir.join("grid.csv"), &csv).unwrap();
        let profile = profile_files("src_gap", "ops", &[dir.join("grid.csv")]).unwrap();
        let ts = profile.timestamp_column.unwrap();
        assert_eq!(ts.interval_secs_median, Some(3600));
        assert_eq!(ts.gap_count, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
