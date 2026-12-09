//! SIH connectors: drop-folder polling and read-only watched-folder scans.
//!
//! The drop folder is flat: every supported top-level file is ingested, then
//! moved to `<drop>/done/` (processed files always move, even when unchanged;
//! failed and unsupported files stay for operator visibility). Watched folders
//! are scanned recursively and never modified. Both paths are idempotent via
//! the manifest natural key `(source_id, source_path, sha256)` and upsert
//! writes; every ingest attempt is HMAC-audited, and a failing ledger fails
//! the file closed before any write.

use crate::access::DocAccess;
use crate::db::{
    insert_record_on, rebuild_hourly_keys_on, upsert_manifest_on, upsert_series_point_on,
    NewManifest, NewRecord, NewSeriesPoint, NewSource, SourceRow, VaultDb,
};
use crate::profile::classify_table;
use crate::tables::{
    media_type_for_path, normalize_ts, parse_unit_from_header, read_table, Cell, MediaType,
};
use crate::AuditSink;
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One poll/scan outcome.
#[derive(Debug, Clone, Default)]
pub struct PollReport {
    pub scanned: usize,
    pub ingested: usize,
    pub skipped_unchanged: usize,
    pub skipped_unsupported: usize,
    pub moved: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// One ingested file outcome (`rows`/`points` are 0 for unchanged files;
/// `points` counts numeric cells written, inserts and overwrites alike).
#[derive(Debug, Clone)]
pub struct FileOutcome {
    pub doc_id: String,
    pub media: String,
    pub rows: usize,
    pub points: usize,
    pub changed: bool,
}

/// Poll a drop folder once: ingest every supported top-level file, move
/// processed files to `done/`, stamp the source poll time.
pub fn poll_drop_folder_once<A: AuditSink>(
    db: &VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source: &NewSource,
    drop_dir: &Path,
) -> Result<PollReport> {
    let row = ensure_source(db, caller, source)?;
    poll_drop_dir_as(db, caller, audit, &row, drop_dir)
}

/// Poll one drop directory as an already-registered source (no ensure step).
pub fn poll_drop_dir_as<A: AuditSink>(
    db: &VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source: &SourceRow,
    drop_dir: &Path,
) -> Result<PollReport> {
    let access = source_access(source);
    let mut names = sorted_dir_names(drop_dir)?;
    names.retain(|name| name != "done" && !name.starts_with('.'));
    let mut report = PollReport::default();
    for name in names {
        let path = drop_dir.join(&name);
        let file_type = std::fs::symlink_metadata(&path)
            .map_err(|e| SovereignError::Io(format!("failed to stat '{}': {e}", path.display())))?;
        if !file_type.is_file() {
            continue; // Flat drop: subdirs and links are never followed.
        }
        report.scanned += 1;
        if media_type_for_path(&path).is_none() {
            report.skipped_unsupported += 1;
            continue;
        }
        match ingest_file(db, caller, audit, source, &path, &access) {
            Ok(outcome) => {
                if outcome.changed {
                    report.ingested += 1;
                } else {
                    report.skipped_unchanged += 1;
                }
                match move_to_done(&path) {
                    Ok(()) => report.moved += 1,
                    Err(e) => {
                        report.failed += 1;
                        report.errors.push(format!("{name}: {e}"));
                    }
                }
            }
            Err(e) => {
                report.failed += 1;
                report.errors.push(format!("{name}: {e}"));
            }
        }
    }
    db.touch_source_poll(&source.source_id)?;
    Ok(report)
}

/// Scan a watched folder recursively without modifying it.
pub fn scan_watched_folder_once<A: AuditSink>(
    db: &VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source: &NewSource,
) -> Result<PollReport> {
    let row = ensure_source(db, caller, source)?;
    scan_watched_dir_as(db, caller, audit, &row)
}

/// Scan one registered watched source at its location (no ensure step).
pub fn scan_watched_dir_as<A: AuditSink>(
    db: &VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source: &SourceRow,
) -> Result<PollReport> {
    let access = source_access(source);
    let mut report = PollReport::default();
    let mut stack = vec![PathBuf::from(&source.location)];
    while let Some(dir) = stack.pop() {
        for name in sorted_dir_names(&dir)? {
            if name.starts_with('.') {
                continue;
            }
            let path = dir.join(&name);
            let file_type = std::fs::symlink_metadata(&path).map_err(|e| {
                SovereignError::Io(format!("failed to stat '{}': {e}", path.display()))
            })?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            report.scanned += 1;
            if media_type_for_path(&path).is_none() {
                report.skipped_unsupported += 1;
                continue;
            }
            match ingest_file(db, caller, audit, source, &path, &access) {
                Ok(outcome) => {
                    if outcome.changed {
                        report.ingested += 1;
                    } else {
                        report.skipped_unchanged += 1;
                    }
                }
                Err(e) => {
                    report.failed += 1;
                    report.errors.push(format!("{}: {e}", path.display()));
                }
            }
        }
    }
    db.touch_source_poll(&source.source_id)?;
    Ok(report)
}

/// Ingest one file under an explicit access label: manifest upsert, then (for
/// tabular files) one `records` row per table row plus one `series_points`
/// row per non-null numeric cell, plus affected hourly buckets, all inside
/// ONE SQLite transaction. Emits started/ingested/failed audit events.
pub fn ingest_file<A: AuditSink>(
    db: &VaultDb,
    caller: &crate::Caller,
    audit: Option<&A>,
    source: &SourceRow,
    path: &Path,
    access: &DocAccess,
) -> Result<FileOutcome> {
    let bytes = std::fs::read(path)
        .map_err(|e| SovereignError::Io(format!("failed to read '{}': {e}", path.display())))?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let filename = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SovereignError::InvalidInput("file has no name".into()))?;
    let media = media_type_for_path(path).ok_or_else(|| {
        SovereignError::InvalidInput(format!("unsupported file type: {filename}"))
    })?;
    if let Some(log) = audit {
        log.append_event(serde_json::json!({
            "kind": "source_file_ingest_started",
            "source_id": source.source_id,
            "filename": filename,
            "media_type": media.as_str(),
            "sha256": sha256,
        }))
        .map_err(|e| SovereignError::Io(format!("audit ledger failed closed: {e}")))?;
    }
    let outcome = ingest_file_inner(
        db, caller, source, path, &filename, media, &bytes, &sha256, access,
    );
    match outcome {
        Ok((doc_id, rows, points)) => {
            if let Some(log) = audit {
                log.append_event(serde_json::json!({
                    "kind": "source_file_ingested",
                    "source_id": source.source_id,
                    "doc_id": doc_id,
                    "filename": filename,
                    "media_type": media.as_str(),
                    "sha256": sha256,
                    "rows": rows,
                    "points": points,
                    "changed": true,
                }))
                .map_err(|e| SovereignError::Io(format!("audit ledger failed: {e}")))?;
            }
            Ok(FileOutcome {
                doc_id,
                media: media.as_str().to_owned(),
                rows,
                points,
                changed: true,
            })
        }
        Err(IngestOutcome::Unchanged(doc_id)) => {
            if let Some(log) = audit {
                log.append_event(serde_json::json!({
                    "kind": "source_file_ingested",
                    "source_id": source.source_id,
                    "doc_id": doc_id,
                    "filename": filename,
                    "media_type": media.as_str(),
                    "sha256": sha256,
                    "rows": 0,
                    "points": 0,
                    "changed": false,
                }))
                .map_err(|e| SovereignError::Io(format!("audit ledger failed: {e}")))?;
            }
            Ok(FileOutcome {
                doc_id,
                media: media.as_str().to_owned(),
                rows: 0,
                points: 0,
                changed: false,
            })
        }
        Err(IngestOutcome::Failed(e)) => {
            if let Some(log) = audit {
                let _ = log.append_event(serde_json::json!({
                    "kind": "source_file_ingest_failed",
                    "source_id": source.source_id,
                    "filename": filename,
                    "error": e.to_string(),
                }));
            }
            Err(e)
        }
    }
}

/// Unchanged-file short-circuit vs hard failure.
enum IngestOutcome {
    Unchanged(String),
    Failed(SovereignError),
}

impl From<SovereignError> for IngestOutcome {
    fn from(err: SovereignError) -> Self {
        Self::Failed(err)
    }
}

#[allow(clippy::too_many_arguments)]
fn ingest_file_inner(
    db: &VaultDb,
    caller: &crate::Caller,
    source: &SourceRow,
    path: &Path,
    filename: &str,
    media: MediaType,
    bytes: &[u8],
    sha256: &str,
    access: &DocAccess,
) -> std::result::Result<(String, usize, usize), IngestOutcome> {
    let source_path = manifest_path(&source.location, path);
    let manifest_access = manifest_access(db, access, media, bytes);
    let manifest = NewManifest {
        source_id: source.source_id.clone(),
        source_path,
        filename: filename.to_owned(),
        media_type: media.as_str().to_owned(),
        sha256: sha256.to_owned(),
        size_bytes: bytes.len() as i64,
    };
    let packs = db.packs();
    let (doc_id, changed, rows, points) = db.in_transaction(|tx| {
        let (doc_id, changed) = upsert_manifest_on(
            tx,
            packs,
            caller,
            &manifest,
            &manifest_access,
            source.retention_days,
        )?;
        if !changed {
            return Ok((doc_id, false, 0, 0));
        }
        if !media.is_tabular() {
            return Ok((doc_id, true, 0, 0));
        }
        let table = read_table(path, media)?;
        let layout = classify_table(&table);
        let fallback_ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut points = 0usize;
        let mut buckets: BTreeSet<(String, String, String)> = BTreeSet::new();
        for (idx, row) in table.rows.iter().enumerate() {
            let row_ts = layout
                .ts_column
                .as_deref()
                .and_then(|col| table.column_index(col))
                .and_then(|ts_idx| row[ts_idx].display())
                .and_then(|text| normalize_ts(&text));
            let entity = entity_key(&table, &layout.entity_columns, row, filename);
            let record_ts = row_ts.clone().unwrap_or_else(|| fallback_ts.clone());
            let row_json = row_json(&table, row);
            let record_access = DocAccess {
                scope: manifest_access.scope.clone(),
                labels: db.union_detected_labels(&row_json, &manifest_access.labels),
                clearance_level: manifest_access.clearance_level,
            };
            insert_record_on(
                tx,
                packs,
                caller,
                &NewRecord {
                    row_key: row_key_for(&doc_id, idx, &record_ts, &entity),
                    row_json,
                    ts: record_ts,
                    source_id: source.source_id.clone(),
                    doc_id: doc_id.clone(),
                },
                &record_access,
            )?;
            // Series need a real row timestamp; timeless rows archive as records only.
            let Some(ts) = row_ts else {
                continue;
            };
            for metric in &layout.numeric_columns {
                let col_idx = table.column_index(metric).expect("classified column");
                if let Some(val) = row[col_idx].coerced_num() {
                    upsert_series_point_on(
                        tx,
                        packs,
                        caller,
                        &NewSeriesPoint {
                            entity: entity.clone(),
                            metric: metric.clone(),
                            ts: ts.clone(),
                            val,
                            unit: parse_unit_from_header(metric),
                            quality: "good".to_owned(),
                            source_id: source.source_id.clone(),
                            doc_id: doc_id.clone(),
                        },
                        &manifest_access,
                    )?;
                    points += 1;
                    if let Some(hour) = hour_truncate(&ts) {
                        buckets.insert((entity.clone(), metric.clone(), hour));
                    }
                }
            }
        }
        let keys: Vec<(String, String, String)> = buckets.into_iter().collect();
        rebuild_hourly_keys_on(tx, &source.source_id, &keys)?;
        Ok((doc_id, true, table.rows.len(), points))
    })?;
    if !changed {
        return Err(IngestOutcome::Unchanged(doc_id));
    }
    Ok((doc_id, rows, points))
}

/// Truncate an RFC 3339 timestamp to its hour bucket (`..T13:00:00Z`).
fn hour_truncate(ts: &str) -> Option<String> {
    ts.get(..13).map(|prefix| format!("{prefix}:00:00Z"))
}

/// Manifest access: source label plus pack-detector hits over document text.
fn manifest_access(db: &VaultDb, access: &DocAccess, media: MediaType, bytes: &[u8]) -> DocAccess {
    let labels = match media {
        MediaType::Md | MediaType::Txt => {
            db.union_detected_labels(&String::from_utf8_lossy(bytes), &access.labels)
        }
        _ => access.labels.clone(),
    };
    DocAccess {
        scope: access.scope.clone(),
        labels,
        clearance_level: access.clearance_level,
    }
}

/// Manifest path: relative to the source location when possible, else the
/// absolute path (stable across multi-dir polls; never bare filenames, which
/// could collide across directories under one source).
fn manifest_path(location: &str, path: &Path) -> String {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    Path::new(location)
        .canonicalize()
        .ok()
        .and_then(|root| {
            abs.strip_prefix(&root)
                .ok()
                .map(|rel| rel.to_string_lossy().into_owned())
        })
        .filter(|rel| !rel.is_empty())
        .unwrap_or_else(|| abs.to_string_lossy().into_owned())
}

/// Entity key: all entity columns joined by `|`, or the filename stem.
fn entity_key(
    table: &crate::tables::Table,
    entity_columns: &[String],
    row: &[Cell],
    filename: &str,
) -> String {
    if entity_columns.is_empty() {
        return filename
            .rsplit('.')
            .next_back()
            .unwrap_or(filename)
            .to_owned();
    }
    entity_columns
        .iter()
        .map(|col| {
            table
                .column_index(col)
                .and_then(|idx| row[idx].display())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn row_json(table: &crate::tables::Table, row: &[Cell]) -> String {
    let mut map = serde_json::Map::new();
    for (idx, name) in table.columns.iter().enumerate() {
        let value = match &row[idx] {
            Cell::Null => serde_json::Value::Null,
            Cell::Num(v) => serde_json::Number::from_f64(*v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Cell::Text(s) => serde_json::Value::String(s.clone()),
            Cell::Bool(b) => serde_json::Value::Bool(*b),
        };
        map.insert(name.clone(), value);
    }
    serde_json::Value::Object(map).to_string()
}

fn row_key_for(doc_id: &str, row_index: usize, ts: &str, entity: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(doc_id.as_bytes());
    hasher.update(b"|");
    hasher.update(row_index.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(ts.as_bytes());
    hasher.update(b"|");
    hasher.update(entity.as_bytes());
    hex::encode(hasher.finalize())
}

fn ensure_source(db: &VaultDb, caller: &crate::Caller, spec: &NewSource) -> Result<SourceRow> {
    if let Some(row) = db.get_source(caller, spec.source_id.trim())? {
        return Ok(row);
    }
    db.insert_source(caller, spec)?;
    db.get_source(caller, spec.source_id.trim())?
        .ok_or_else(|| {
            SovereignError::Internal(format!("source '{}' vanished after insert", spec.source_id))
        })
}

fn source_access(source: &SourceRow) -> DocAccess {
    DocAccess {
        scope: source.scope.clone(),
        labels: source.labels.clone(),
        clearance_level: source.clearance_level,
    }
}

fn sorted_dir_names(dir: &Path) -> Result<Vec<String>> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| SovereignError::Io(format!("failed to list '{}': {e}", dir.display())))?;
    let mut names: Vec<String> = entries
        .map(|e| {
            e.map_err(|e| SovereignError::Io(format!("failed to list '{}': {e}", dir.display())))
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// Move a processed drop file to `done/`, de-duplicating the target name.
fn move_to_done(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        SovereignError::InvalidInput(format!("file has no parent: {}", path.display()))
    })?;
    let done = parent.join("done");
    std::fs::create_dir_all(&done)
        .map_err(|e| SovereignError::Io(format!("failed to create done dir: {e}")))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut target = done.join(&name);
    let mut counter = 2;
    while target.exists() {
        let suffixed = match name.rsplit_once('.') {
            Some((stem, ext)) => format!("{stem}-{counter}.{ext}"),
            None => format!("{name}-{counter}"),
        };
        target = done.join(suffixed);
        counter += 1;
    }
    std::fs::rename(path, &target)
        .map_err(|e| SovereignError::Io(format!("failed to move '{}': {e}", path.display())))?;
    Ok(())
}
