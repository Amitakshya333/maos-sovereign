//! Company vault store (`vault/raw.sqlite`, CONTRACTS 2.2) with Caller-filtered reads.

use crate::access::{authorize_write, DocAccess};
use crate::caller::Caller;
use crate::filter::build_caller_filter;
use crate::packs::{builtin_packs, detect_labels, LabelPack};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use rusqlite::types::Value;
use serde::{Deserialize, Serialize};
use sovereign_types::{Result, SovereignError};
use std::path::Path;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique row id with the given prefix (`fct_...`).
fn new_id(prefix: &str) -> String {
    let n = ID_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;
    let entropy = n
        .wrapping_add(nanos)
        .wrapping_add((std::process::id() as u64).wrapping_mul(0x9E3779B97F4A7C15));
    format!("{prefix}_{entropy:012x}")
}

/// Exact CONTRACTS 2.2 schema for `vault/raw.sqlite`.
const VAULT_SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS vault_sources (
  source_id       TEXT PRIMARY KEY,
  kind            TEXT NOT NULL,
  location        TEXT NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  retention_days  INTEGER NOT NULL DEFAULT 90,
  schema_hash     TEXT NOT NULL DEFAULT '',
  enabled         INTEGER NOT NULL DEFAULT 1,
  last_polled_at  TEXT,
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS doc_manifest (
  doc_id          TEXT PRIMARY KEY,
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  source_path     TEXT NOT NULL,
  filename        TEXT NOT NULL,
  media_type      TEXT NOT NULL,
  sha256          TEXT NOT NULL,
  size_bytes      INTEGER NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  status          TEXT NOT NULL DEFAULT 'active',
  retention_until TEXT,
  ingested_at     TEXT NOT NULL,
  updated_at      TEXT NOT NULL,
  UNIQUE (source_id, source_path, sha256)
);
CREATE INDEX IF NOT EXISTS idx_doc_manifest_scope
  ON doc_manifest(scope, clearance_level, status);
CREATE TABLE IF NOT EXISTS series_points (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  entity          TEXT NOT NULL,
  metric          TEXT NOT NULL,
  ts              TEXT NOT NULL,
  val             REAL NOT NULL,
  unit            TEXT NOT NULL DEFAULT '',
  quality         TEXT NOT NULL DEFAULT 'good',
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  ingested_at     TEXT NOT NULL,
  UNIQUE (source_id, scope, entity, metric, ts)
);
CREATE INDEX IF NOT EXISTS idx_series_points_lookup
  ON series_points(scope, clearance_level, entity, metric, ts);
CREATE TABLE IF NOT EXISTS series_hourly (
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  scope           TEXT NOT NULL,
  clearance_level INTEGER NOT NULL DEFAULT 1,
  entity          TEXT NOT NULL,
  metric          TEXT NOT NULL,
  hour            TEXT NOT NULL,
  min             REAL NOT NULL,
  max             REAL NOT NULL,
  avg             REAL NOT NULL,
  n               INTEGER NOT NULL,
  unit            TEXT NOT NULL DEFAULT '',
  labels_json     TEXT NOT NULL DEFAULT '[]',
  PRIMARY KEY (source_id, scope, entity, metric, hour)
);
CREATE INDEX IF NOT EXISTS idx_series_hourly_lookup
  ON series_hourly(scope, clearance_level, entity, metric, hour);
CREATE TABLE IF NOT EXISTS records (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  row_key         TEXT NOT NULL,
  row_json        TEXT NOT NULL,
  ts              TEXT NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  ingested_at     TEXT NOT NULL,
  UNIQUE (source_id, row_key)
);
CREATE INDEX IF NOT EXISTS idx_records_scope_ts
  ON records(scope, clearance_level, ts DESC);
CREATE TABLE IF NOT EXISTS source_profiles (
  profile_id    TEXT PRIMARY KEY,
  source_id     TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  schema_hash   TEXT NOT NULL,
  profile_json  TEXT NOT NULL,
  profiled_at   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_facts (
  id              TEXT PRIMARY KEY,
  subject         TEXT NOT NULL,
  predicate       TEXT NOT NULL,
  object          TEXT NOT NULL,
  unit            TEXT NOT NULL DEFAULT '',
  valid_from      TEXT NOT NULL,
  valid_to        TEXT,
  ingested_at     TEXT NOT NULL,
  source_kind     TEXT NOT NULL,
  source_id       TEXT NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  superseded_by   TEXT REFERENCES kb_facts(id),
  review_status   TEXT NOT NULL DEFAULT 'committed'
);
CREATE INDEX IF NOT EXISTS idx_kb_facts_subject_time
  ON kb_facts(subject, valid_from, valid_to, scope, clearance_level);
CREATE TABLE IF NOT EXISTS vault_notes (
  path            TEXT PRIMARY KEY,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  title           TEXT NOT NULL,
  note_kind       TEXT NOT NULL,
  date            TEXT,
  sha256          TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vault_notes_scope_kind_date
  ON vault_notes(scope, clearance_level, note_kind, date);
CREATE TABLE IF NOT EXISTS vault_links (
  src_path TEXT NOT NULL REFERENCES vault_notes(path) ON DELETE CASCADE,
  dst_path TEXT NOT NULL,
  kind     TEXT NOT NULL,
  PRIMARY KEY (src_path, dst_path, kind)
);
CREATE INDEX IF NOT EXISTS idx_vault_links_dst
  ON vault_links(dst_path);
"#;

/// New source registration (test/setup helper; CW-07 gates this behind admin Caller).
#[derive(Debug, Clone)]
pub struct NewSource {
    pub source_id: String,
    pub kind: String,
    pub location: String,
    pub scope: String,
    pub labels: Vec<String>,
    pub clearance: String,
    pub retention_days: i64,
}

/// New numeric series point.
#[derive(Debug, Clone)]
pub struct NewSeriesPoint {
    pub entity: String,
    pub metric: String,
    pub ts: String,
    pub val: f64,
    pub unit: String,
    pub quality: String,
    pub source_id: String,
}

/// Series query constraints (ANDed with the Caller predicate).
#[derive(Debug, Clone)]
pub struct SeriesQuery {
    pub entity: Option<String>,
    pub metric: Option<String>,
    pub scope: Option<String>,
    pub from_ts: Option<String>,
    pub to_ts: Option<String>,
    pub limit: usize,
}

/// One series row visible to the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesRow {
    pub entity: String,
    pub metric: String,
    pub ts: String,
    pub val: f64,
    pub unit: String,
    pub scope: String,
}

/// New bi-temporal fact (rows are superseded, never deleted).
#[derive(Debug, Clone)]
pub struct NewFact {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub unit: String,
    pub valid_from: String,
    pub valid_to: Option<String>,
    pub source_kind: String,
    pub source_id: String,
}

/// Fact query constraints (ANDed with the Caller predicate).
#[derive(Debug, Clone)]
pub struct FactQuery {
    pub subject: String,
    pub predicate: Option<String>,
    pub as_of: Option<String>,
    pub scope: Option<String>,
}

/// One fact row visible to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactRow {
    pub id: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub unit: String,
    pub valid_from: String,
    pub valid_to: Option<String>,
    pub source_kind: String,
    pub source_id: String,
    pub scope: String,
}

/// New vault note index entry (the Markdown body lives under `vault/notes/`).
#[derive(Debug, Clone)]
pub struct NewNote {
    pub path: String,
    pub title: String,
    pub note_kind: String,
    pub date: Option<String>,
    pub sha256: String,
}

/// One note row visible to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRow {
    pub path: String,
    pub scope: String,
    pub title: String,
    pub note_kind: String,
    pub date: Option<String>,
    pub sha256: String,
}

/// Thread-safe vault store with Caller-filtered reads.
pub struct VaultDb {
    conn: Mutex<Connection>,
    packs: Vec<LabelPack>,
}

impl VaultDb {
    /// Open or create a persistent vault database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed to create vault dir '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path).map_err(sqlite_err)?;
        Self::from_connection(conn)
    }

    /// Open an isolated in-memory vault database (useful for tests).
    pub fn open_in_memory() -> Result<Self> {
        Connection::open_in_memory()
            .map_err(sqlite_err)
            .and_then(Self::from_connection)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_millis(5000))
            .map_err(sqlite_err)?;
        conn.execute_batch(VAULT_SCHEMA_SQL).map_err(sqlite_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
            packs: builtin_packs(),
        })
    }

    /// Override the label packs used for Caller filtering (defaults to builtins).
    pub fn with_packs(mut self, packs: Vec<LabelPack>) -> Self {
        self.packs = packs;
        self
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| SovereignError::Internal("vault SQLite mutex poisoned".into()))
    }

    fn with_detected_labels(&self, text: &str, labels: &[String]) -> Vec<String> {
        let mut out: Vec<String> = labels.to_vec();
        for detected in detect_labels(text, &self.packs) {
            if !out.contains(&detected) {
                out.push(detected);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Register a source row (test/setup helper; CW-07 gates this behind admin Caller).
    pub fn insert_source(&self, spec: &NewSource) -> Result<()> {
        if spec.source_id.trim().is_empty() {
            return Err(SovereignError::InvalidInput("source_id must not be empty".into()));
        }
        let access = DocAccess::new(&spec.scope, spec.labels.clone(), &spec.clearance)?;
        let conn = self.lock_conn()?;
        let now = now_rfc3339();
        conn.execute(
            "INSERT OR REPLACE INTO vault_sources (source_id, kind, location, scope, labels_json, clearance_level, retention_days, schema_hash, enabled, last_polled_at, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', 1, NULL, ?8, ?8)",
            params![
                spec.source_id.trim(),
                spec.kind.trim(),
                spec.location.trim(),
                access.scope,
                labels_json(&access.labels)?,
                access.clearance_level,
                spec.retention_days,
                now,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Insert one series point under an authorized access label.
    pub fn insert_series_point(
        &self,
        caller: &Caller,
        point: &NewSeriesPoint,
        access: &DocAccess,
    ) -> Result<i64> {
        if point.entity.trim().is_empty()
            || point.metric.trim().is_empty()
            || point.ts.trim().is_empty()
        {
            return Err(SovereignError::InvalidInput(
                "series entity, metric and ts must not be empty".into(),
            ));
        }
        let authed = authorize_write(caller, &self.packs, access)?;
        let conn = self.lock_conn()?;
        let now = now_rfc3339();
        conn.execute(
            "INSERT INTO series_points (entity, metric, ts, val, unit, quality, source_id, scope, labels_json, clearance_level, ingested_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                point.entity.trim(),
                point.metric.trim(),
                point.ts.trim(),
                point.val,
                point.unit,
                point.quality,
                point.source_id,
                authed.scope,
                labels_json(&authed.labels)?,
                authed.clearance_level,
                now,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(conn.last_insert_rowid())
    }

    /// Query series points; the Caller predicate runs inside SQL before `LIMIT`.
    pub fn query_series_as(&self, caller: &Caller, q: &SeriesQuery) -> Result<Vec<SeriesRow>> {
        let filter =
            build_caller_filter(caller, &self.packs, "scope", "clearance_level", "labels_json");
        let mut sql = String::from(
            "SELECT entity, metric, ts, val, unit, scope FROM series_points WHERE ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        if let Some(entity) = q.entity.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND entity = ?");
            query_params.push(Value::Text(entity.to_owned()));
        }
        if let Some(metric) = q.metric.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND metric = ?");
            query_params.push(Value::Text(metric.to_owned()));
        }
        if let Some(scope) = q.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        if let Some(from) = q.from_ts.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND ts >= ?");
            query_params.push(Value::Text(from.to_owned()));
        }
        if let Some(to) = q.to_ts.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND ts <= ?");
            query_params.push(Value::Text(to.to_owned()));
        }
        sql.push_str(" ORDER BY ts ASC LIMIT ?");
        query_params.push(Value::Integer(q.limit as i64));
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(SeriesRow {
                    entity: row.get(0)?,
                    metric: row.get(1)?,
                    ts: row.get(2)?,
                    val: row.get(3)?,
                    unit: row.get(4)?,
                    scope: row.get(5)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Insert one fact; detectors union extra labels before authorization.
    pub fn insert_fact(
        &self,
        caller: &Caller,
        fact: &NewFact,
        access: &DocAccess,
    ) -> Result<String> {
        if fact.subject.trim().is_empty() || fact.predicate.trim().is_empty() {
            return Err(SovereignError::InvalidInput(
                "fact subject and predicate must not be empty".into(),
            ));
        }
        let labels = self.with_detected_labels(&fact.object, &access.labels);
        let requested = DocAccess {
            scope: access.scope.clone(),
            labels,
            clearance_level: access.clearance_level,
        };
        let authed = authorize_write(caller, &self.packs, &requested)?;
        let id = new_id("fct");
        let now = now_rfc3339();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO kb_facts (id, subject, predicate, object, unit, valid_from, valid_to, ingested_at, source_kind, source_id, scope, labels_json, clearance_level, superseded_by, review_status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, 'committed')",
            params![
                id,
                fact.subject.trim(),
                fact.predicate.trim(),
                fact.object,
                fact.unit,
                fact.valid_from.trim(),
                fact.valid_to,
                now,
                fact.source_kind,
                fact.source_id,
                authed.scope,
                labels_json(&authed.labels)?,
                authed.clearance_level,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(id)
    }

    /// Query facts; the Caller predicate runs inside SQL before `LIMIT`.
    pub fn query_facts_as(&self, caller: &Caller, q: &FactQuery) -> Result<Vec<FactRow>> {
        let filter =
            build_caller_filter(caller, &self.packs, "scope", "clearance_level", "labels_json");
        let mut sql = String::from(
            "SELECT id, subject, predicate, object, unit, valid_from, valid_to, source_kind, source_id, scope FROM kb_facts WHERE ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        sql.push_str(" AND subject = ?");
        query_params.push(Value::Text(q.subject.clone()));
        if let Some(predicate) = q
            .predicate
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sql.push_str(" AND predicate = ?");
            query_params.push(Value::Text(predicate.to_owned()));
        }
        if let Some(scope) = q.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        if let Some(as_of) = q.as_of.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND valid_from <= ? AND (valid_to IS NULL OR valid_to > ?)");
            query_params.push(Value::Text(as_of.to_owned()));
            query_params.push(Value::Text(as_of.to_owned()));
        }
        sql.push_str(" ORDER BY valid_from ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(FactRow {
                    id: row.get(0)?,
                    subject: row.get(1)?,
                    predicate: row.get(2)?,
                    object: row.get(3)?,
                    unit: row.get(4)?,
                    valid_from: row.get(5)?,
                    valid_to: row.get(6)?,
                    source_kind: row.get(7)?,
                    source_id: row.get(8)?,
                    scope: row.get(9)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Insert one note index entry; detectors scan the title before authorization.
    pub fn insert_note(
        &self,
        caller: &Caller,
        note: &NewNote,
        access: &DocAccess,
    ) -> Result<()> {
        if note.path.trim().is_empty() || note.title.trim().is_empty() {
            return Err(SovereignError::InvalidInput(
                "note path and title must not be empty".into(),
            ));
        }
        let labels = self.with_detected_labels(&note.title, &access.labels);
        let requested = DocAccess {
            scope: access.scope.clone(),
            labels,
            clearance_level: access.clearance_level,
        };
        let authed = authorize_write(caller, &self.packs, &requested)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO vault_notes (path, scope, labels_json, clearance_level, title, note_kind, date, sha256, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                note.path.trim(),
                authed.scope,
                labels_json(&authed.labels)?,
                authed.clearance_level,
                note.title.trim(),
                note.note_kind.trim(),
                note.date,
                note.sha256,
                now_rfc3339(),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Fetch one note by path (`None` when missing or not visible to the caller).
    pub fn get_note_as(&self, caller: &Caller, path: &str) -> Result<Option<NoteRow>> {
        let filter =
            build_caller_filter(caller, &self.packs, "scope", "clearance_level", "labels_json");
        let sql = format!(
            "SELECT path, scope, title, note_kind, date, sha256 FROM vault_notes WHERE path = ? AND ({})",
            filter.clause
        );
        let mut query_params = vec![Value::Text(path.to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        conn.query_row(&sql, params_from_iter(query_params), |row| {
            Ok(NoteRow {
                path: row.get(0)?,
                scope: row.get(1)?,
                title: row.get(2)?,
                note_kind: row.get(3)?,
                date: row.get(4)?,
                sha256: row.get(5)?,
            })
        })
        .optional()
        .map_err(sqlite_err)
    }

    /// List notes; the Caller predicate runs inside SQL (hidden notes never counted).
    pub fn list_notes_as(
        &self,
        caller: &Caller,
        scope: Option<&str>,
    ) -> Result<Vec<NoteRow>> {
        let filter =
            build_caller_filter(caller, &self.packs, "scope", "clearance_level", "labels_json");
        let mut sql = String::from(
            "SELECT path, scope, title, note_kind, date, sha256 FROM vault_notes WHERE ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        sql.push_str(" ORDER BY path ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(NoteRow {
                    path: row.get(0)?,
                    scope: row.get(1)?,
                    title: row.get(2)?,
                    note_kind: row.get(3)?,
                    date: row.get(4)?,
                    sha256: row.get(5)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn labels_json(labels: &[String]) -> Result<String> {
    serde_json::to_string(labels)
        .map_err(|e| SovereignError::Internal(format!("failed to encode labels: {e}")))
}

fn sqlite_err(err: rusqlite::Error) -> SovereignError {
    SovereignError::Internal(format!("sqlite error: {err}"))
}
