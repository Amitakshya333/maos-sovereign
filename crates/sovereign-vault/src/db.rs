//! Company vault store (`vault/raw.sqlite`, CONTRACTS 2.2) with Caller-filtered reads.

use crate::access::{authorize_write, DocAccess};
use crate::caller::Caller;
use crate::filter::build_caller_filter;
use crate::packs::{builtin_packs, detect_labels, LabelPack};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::path::Path;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lifecycle predicate for manifest-owned rows: legacy rows (`doc_id = ''`)
/// stay visible; owned rows need an `active` manifest.
const MANIFEST_VISIBLE_PREDICATE: &str = " AND (o.doc_id = '' OR EXISTS (SELECT 1 FROM doc_manifest m WHERE m.doc_id = o.doc_id AND m.status = 'active'))";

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
  doc_id          TEXT NOT NULL DEFAULT '',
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
  doc_id          TEXT NOT NULL DEFAULT '',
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
  profile_id      TEXT PRIMARY KEY,
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  schema_hash     TEXT NOT NULL,
  profile_json    TEXT NOT NULL,
  profiled_at     TEXT NOT NULL,
  scope           TEXT,
  labels_json     TEXT,
  clearance_level INTEGER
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
  tags_json       TEXT NOT NULL DEFAULT '[]',
  anomaly_count   INTEGER NOT NULL DEFAULT 0,
  updated_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vault_notes_scope_kind_date
  ON vault_notes(scope, clearance_level, note_kind, date);
CREATE VIRTUAL TABLE IF NOT EXISTS note_fts USING fts5(path UNINDEXED, title, body, tags);
CREATE TABLE IF NOT EXISTS digest_runs (
  scope         TEXT NOT NULL,
  date          TEXT NOT NULL,
  finished_at   TEXT NOT NULL,
  notes_written INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (scope, date)
);
CREATE TABLE IF NOT EXISTS vault_links (
  src_path TEXT NOT NULL REFERENCES vault_notes(path) ON DELETE CASCADE,
  dst_path TEXT NOT NULL,
  kind     TEXT NOT NULL,
  PRIMARY KEY (src_path, dst_path, kind)
);
CREATE INDEX IF NOT EXISTS idx_vault_links_dst
  ON vault_links(dst_path);
CREATE TABLE IF NOT EXISTS retention_completions (
  purge_seq    INTEGER PRIMARY KEY AUTOINCREMENT,
  created_at   TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  emitted_at   TEXT
);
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
    /// Owning manifest id (`""` = legacy direct write, always visible).
    pub doc_id: String,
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
    pub doc_id: String,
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
    pub tags: Vec<String>,
    pub anomaly_count: u64,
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
    pub tags: Vec<String>,
    pub anomaly_count: u64,
    pub updated_at: String,
}

/// Raw note columns (tags parsed outside the rusqlite closure).
type NoteRowTuple = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    String,
);

/// One FTS note hit visible to the caller.
#[derive(Debug, Clone, Serialize)]
pub struct NoteHit {
    pub path: String,
    pub title: String,
    pub scope: String,
    pub snippet: String,
    pub score: f64,
}

/// One completed per-scope digest run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestRunRow {
    pub scope: String,
    pub date: String,
    pub finished_at: String,
    pub notes_written: u64,
}

/// One wikilink edge between two notes (both ends visible to the caller).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRow {
    pub src: String,
    pub dst: String,
    pub kind: String,
}

/// Resolution result for an inline `[[wikilink]]` token inside a note body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedWikilink {
    pub raw: String,
    pub target: Option<String>,
    pub resolved: bool,
}

/// One registered source row.
#[derive(Debug, Clone)]
pub struct SourceRow {
    pub source_id: String,
    pub kind: String,
    pub location: String,
    pub scope: String,
    pub labels: Vec<String>,
    pub clearance_level: i64,
    pub retention_days: i64,
    pub schema_hash: String,
    pub enabled: bool,
    pub last_polled_at: Option<String>,
    pub created_at: String,
}

/// New document manifest entry (file identity; access label comes separately).
#[derive(Debug, Clone)]
pub struct NewManifest {
    pub source_id: String,
    pub source_path: String,
    pub filename: String,
    pub media_type: String,
    pub sha256: String,
    pub size_bytes: i64,
}

/// One manifest row visible to the caller.
#[derive(Debug, Clone)]
pub struct ManifestRow {
    pub doc_id: String,
    pub source_id: String,
    pub source_path: String,
    pub filename: String,
    pub media_type: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub scope: String,
    pub labels: Vec<String>,
    pub clearance_level: i64,
    pub status: String,
    pub retention_until: Option<String>,
    pub ingested_at: String,
    pub updated_at: String,
}

/// New non-numeric tabular row.
#[derive(Debug, Clone)]
pub struct NewRecord {
    pub row_key: String,
    pub row_json: String,
    pub ts: String,
    pub source_id: String,
    /// Owning manifest id (`""` = legacy direct write, always visible).
    pub doc_id: String,
}

/// One record row visible to the caller.
#[derive(Debug, Clone)]
pub struct RecordRow {
    pub id: i64,
    pub row_key: String,
    pub row_json: String,
    pub ts: String,
    pub scope: String,
    pub doc_id: String,
}

/// Record query constraints (ANDed with the Caller predicate).
#[derive(Debug, Clone)]
pub struct RecordQuery {
    pub scope: Option<String>,
    pub from_ts: Option<String>,
    pub to_ts: Option<String>,
    pub limit: usize,
}

/// One hourly rollup bucket visible to the caller.
#[derive(Debug, Clone)]
pub struct HourlyRow {
    pub entity: String,
    pub metric: String,
    pub hour: String,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    pub n: i64,
    pub unit: String,
    pub scope: String,
}

/// Hourly query constraints (ANDed with the Caller predicate).
#[derive(Debug, Clone)]
pub struct HourlyQuery {
    pub entity: Option<String>,
    pub metric: Option<String>,
    pub scope: Option<String>,
    pub from_hour: Option<String>,
    pub to_hour: Option<String>,
    pub limit: usize,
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
        // WAL + NORMAL: bulk ingest is many small writes; the raw store is a
        // derived cache (source files survive in done//watched folders), so a
        // torn last transaction on power loss is repaired by re-ingest.
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(sqlite_err)?;
        conn.execute_batch(VAULT_SCHEMA_SQL).map_err(sqlite_err)?;
        // Additive review-fix columns for databases created before CW-07 review.
        ensure_column(&conn, "series_points", "doc_id", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&conn, "records", "doc_id", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&conn, "source_profiles", "scope", "TEXT")?;
        ensure_column(&conn, "source_profiles", "labels_json", "TEXT")?;
        ensure_column(&conn, "source_profiles", "clearance_level", "INTEGER")?;
        // CW-10 review columns for databases created before the digest work.
        ensure_column(
            &conn,
            "vault_notes",
            "tags_json",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        ensure_column(
            &conn,
            "vault_notes",
            "anomaly_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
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

    /// Run `f` inside one SQLite transaction (rollback on error). The closure
    /// must use only the `*_on` connection-level helpers: calling back into
    /// locking `VaultDb` methods would deadlock the mutex.
    pub fn in_transaction<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let out = f(&tx)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(out)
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

    /// Union pack-detector labels over free text with a base label set (connectors).
    pub fn union_detected_labels(&self, text: &str, labels: &[String]) -> Vec<String> {
        self.with_detected_labels(text, labels)
    }

    /// Label packs for connection-level writes inside transactions.
    pub(crate) fn packs(&self) -> &[LabelPack] {
        &self.packs
    }

    /// Register a source row (admin only). Re-registration updates config
    /// columns in place; data, `created_at`, poll stamp, and schema hash
    /// survive (never OR REPLACE: that cascade-deletes the source's rows).
    /// The access triple (scope/labels/clearance) is immutable while the
    /// source owns rows: mixed-label points would corrupt hourly buckets
    /// (`MIN(labels_json)` drops label sets), so relabeling requires purging
    /// the source data first. Empty sources may be relabeled freely.
    pub fn insert_source(&self, caller: &Caller, spec: &NewSource) -> Result<()> {
        if !caller.is_admin() {
            return Err(SovereignError::PolicyDenied(
                "source registration is admin-only".into(),
            ));
        }
        if spec.source_id.trim().is_empty() {
            return Err(SovereignError::InvalidInput(
                "source_id must not be empty".into(),
            ));
        }
        let access = DocAccess::new(&spec.scope, spec.labels.clone(), &spec.clearance)?;
        let new_labels_json = labels_json(&access.labels)?;
        let conn = self.lock_conn()?;
        let existing: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT scope, labels_json, clearance_level FROM vault_sources WHERE source_id = ?1",
                params![spec.source_id.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        if let Some((scope, labels_json_text, clearance_level)) = existing {
            if scope != access.scope
                || labels_json_text != new_labels_json
                || clearance_level != access.clearance_level
            {
                let rows: i64 = conn
                    .query_row(
                        "SELECT (SELECT COUNT(*) FROM series_points WHERE source_id = ?1) + (SELECT COUNT(*) FROM records WHERE source_id = ?1) + (SELECT COUNT(*) FROM doc_manifest WHERE source_id = ?1)",
                        params![spec.source_id.trim()],
                        |r| r.get(0),
                    )
                    .map_err(sqlite_err)?;
                if rows > 0 {
                    return Err(SovereignError::PolicyDenied(
                        "source scope/labels/clearance are immutable while rows exist; purge the source data first".into(),
                    ));
                }
            }
        }
        let now = now_rfc3339();
        conn.execute(
            "INSERT INTO vault_sources (source_id, kind, location, scope, labels_json, clearance_level, retention_days, schema_hash, enabled, last_polled_at, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', 1, NULL, ?8, ?8) ON CONFLICT(source_id) DO UPDATE SET kind = excluded.kind, location = excluded.location, scope = excluded.scope, labels_json = excluded.labels_json, clearance_level = excluded.clearance_level, retention_days = excluded.retention_days, updated_at = excluded.updated_at",
            params![
                spec.source_id.trim(),
                spec.kind.trim(),
                spec.location.trim(),
                access.scope,
                new_labels_json,
                access.clearance_level,
                spec.retention_days,
                now,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Delete a source row and its rows via foreign-key cascade (admin only).
    /// Returns false when the id is unknown.
    pub fn delete_source(&self, caller: &Caller, source_id: &str) -> Result<bool> {
        if !caller.is_admin() {
            return Err(SovereignError::PolicyDenied(
                "source deletion is admin-only".into(),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM vault_sources WHERE source_id = ?1",
            params![source_id.trim()],
        )
        .map_err(sqlite_err)?;
        Ok(conn.changes() > 0)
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
            "INSERT INTO series_points (entity, metric, ts, val, unit, quality, source_id, doc_id, scope, labels_json, clearance_level, ingested_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                point.entity.trim(),
                point.metric.trim(),
                point.ts.trim(),
                point.val,
                point.unit,
                point.quality,
                point.source_id,
                point.doc_id,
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
    /// Rows owned by a superseded/deleted manifest are hidden; legacy rows
    /// with no manifest (`doc_id = ''`) stay visible.
    pub fn query_series_as(&self, caller: &Caller, q: &SeriesQuery) -> Result<Vec<SeriesRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT entity, metric, ts, val, unit, scope, doc_id FROM series_points o WHERE ",
        );
        sql.push_str(&filter.clause);
        sql.push_str(MANIFEST_VISIBLE_PREDICATE);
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
        if let Some(from) = q
            .from_ts
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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
                    doc_id: row.get(6)?,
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

    /// Close one live fact row at `valid_to`, linked from `superseded_by`.
    /// The caller must be authorized to write the row's own access label;
    /// unknown or already-closed ids are idempotent no-ops.
    pub fn close_fact_as(
        &self,
        caller: &Caller,
        id: &str,
        valid_to: &str,
        superseded_by: &str,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT scope, labels_json, clearance_level FROM kb_facts WHERE id = ?1",
                params![id.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        let Some((scope, labels_json, clearance_level)) = row else {
            return Ok(());
        };
        authorize_write(
            caller,
            &self.packs,
            &DocAccess {
                scope,
                labels: parse_labels(labels_json)?,
                clearance_level,
            },
        )?;
        conn.execute(
            "UPDATE kb_facts SET valid_to = ?1, superseded_by = ?2 WHERE id = ?3 AND valid_to IS NULL",
            params![valid_to, superseded_by, id.trim()],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Query facts; the Caller predicate runs inside SQL before `LIMIT`.
    pub fn query_facts_as(&self, caller: &Caller, q: &FactQuery) -> Result<Vec<FactRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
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
            // A bare YYYY-MM-DD means end of that day ("true on date X").
            let as_of = if as_of.len() == 10 {
                format!("{as_of}T23:59:59Z")
            } else {
                as_of.to_owned()
            };
            sql.push_str(" AND valid_from <= ? AND (valid_to IS NULL OR valid_to > ?)");
            query_params.push(Value::Text(as_of.clone()));
            query_params.push(Value::Text(as_of));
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
    pub fn insert_note(&self, caller: &Caller, note: &NewNote, access: &DocAccess) -> Result<()> {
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
        let mut authed = authorize_write(caller, &self.packs, &requested)?;
        let note_path = note.path.trim();
        let conn = self.lock_conn()?;
        if let Some((existing_scope, existing_labels_raw, existing_clearance)) = conn
            .query_row(
                "SELECT scope, labels_json, clearance_level FROM vault_notes WHERE path = ?1",
                params![note_path],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sqlite_err)?
        {
            let existing_labels = parse_labels(existing_labels_raw)?;
            let existing_access = DocAccess {
                scope: existing_scope,
                labels: existing_labels.clone(),
                clearance_level: existing_clearance,
            };
            authorize_write(caller, &self.packs, &existing_access)?;
            let mut merged_labels = authed.labels.clone();
            for label in existing_labels {
                if !merged_labels.contains(&label) {
                    merged_labels.push(label);
                }
            }
            let merged_requested = DocAccess {
                scope: existing_access.scope,
                labels: merged_labels,
                clearance_level: existing_clearance.max(authed.clearance_level),
            };
            authed = authorize_write(caller, &self.packs, &merged_requested)?;
        }
        conn.execute(
            "INSERT OR REPLACE INTO vault_notes (path, scope, labels_json, clearance_level, title, note_kind, date, sha256, tags_json, anomaly_count, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                note_path,
                authed.scope,
                labels_json(&authed.labels)?,
                authed.clearance_level,
                note.title.trim(),
                note.note_kind.trim(),
                note.date,
                note.sha256,
                labels_json(&note.tags)?,
                note.anomaly_count as i64,
                now_rfc3339(),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Fetch one note by path (`None` when missing or not visible to the caller).
    pub fn get_note_as(&self, caller: &Caller, path: &str) -> Result<Option<NoteRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let sql = format!(
            "SELECT path, scope, title, note_kind, date, sha256, tags_json, anomaly_count, updated_at FROM vault_notes WHERE path = ? AND ({})",
            filter.clause
        );
        let mut query_params = vec![Value::Text(path.to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let raw: Option<NoteRowTuple> = conn
            .query_row(&sql, params_from_iter(query_params), |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .optional()
            .map_err(sqlite_err)?;
        raw.map(
            |(
                path,
                scope,
                title,
                note_kind,
                date,
                sha256,
                tags_json,
                anomaly_count,
                updated_at,
            )| {
                Ok(NoteRow {
                    path,
                    scope,
                    title,
                    note_kind,
                    date,
                    sha256,
                    tags: parse_labels(tags_json)?,
                    anomaly_count: anomaly_count as u64,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    /// List notes; the Caller predicate runs inside SQL (hidden notes never counted).
    pub fn list_notes_as(&self, caller: &Caller, scope: Option<&str>) -> Result<Vec<NoteRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT path, scope, title, note_kind, date, sha256, tags_json, anomaly_count, updated_at FROM vault_notes WHERE ",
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
        let raw: Vec<NoteRowTuple> = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .map_err(sqlite_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        raw.into_iter()
            .map(
                |(
                    path,
                    scope,
                    title,
                    note_kind,
                    date,
                    sha256,
                    tags_json,
                    anomaly_count,
                    updated_at,
                )| {
                    Ok(NoteRow {
                        path,
                        scope,
                        title,
                        note_kind,
                        date,
                        sha256,
                        tags: parse_labels(tags_json)?,
                        anomaly_count: anomaly_count as u64,
                        updated_at,
                    })
                },
            )
            .collect()
    }
    /// Fetch one source row by id; invisible sources read as `None`.
    pub fn get_source(&self, caller: &Caller, source_id: &str) -> Result<Option<SourceRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT source_id, kind, location, scope, labels_json, clearance_level, retention_days, schema_hash, enabled, last_polled_at, created_at FROM vault_sources WHERE source_id = ? AND ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = vec![Value::Text(source_id.to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let row: Option<SourceColumns> = conn
            .query_row(&sql, params_from_iter(query_params), |r| {
                Ok(SourceColumns {
                    source_id: r.get(0)?,
                    kind: r.get(1)?,
                    location: r.get(2)?,
                    scope: r.get(3)?,
                    labels_json: r.get(4)?,
                    clearance_level: r.get(5)?,
                    retention_days: r.get(6)?,
                    schema_hash: r.get(7)?,
                    enabled: r.get(8)?,
                    last_polled_at: r.get(9)?,
                    created_at: r.get(10)?,
                })
            })
            .optional()
            .map_err(sqlite_err)?;
        row.map(SourceColumns::into_row).transpose()
    }

    /// List visible source rows ordered by id.
    pub fn list_sources(&self, caller: &Caller) -> Result<Vec<SourceRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT source_id, kind, location, scope, labels_json, clearance_level, retention_days, schema_hash, enabled, last_polled_at, created_at FROM vault_sources WHERE ",
        );
        sql.push_str(&filter.clause);
        sql.push_str(" ORDER BY source_id ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(filter.params), |r| {
                Ok(SourceColumns {
                    source_id: r.get(0)?,
                    kind: r.get(1)?,
                    location: r.get(2)?,
                    scope: r.get(3)?,
                    labels_json: r.get(4)?,
                    clearance_level: r.get(5)?,
                    retention_days: r.get(6)?,
                    schema_hash: r.get(7)?,
                    enabled: r.get(8)?,
                    last_polled_at: r.get(9)?,
                    created_at: r.get(10)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?
            .into_iter()
            .map(SourceColumns::into_row)
            .collect()
    }

    // ---- CW-10 note links, FTS index, viewer reads, digest runs ----

    /// Replace the outgoing links of one note (digest rebuilds + note sync).
    /// The caller must be authorized to write the note's own access label.
    pub fn replace_note_links(
        &self,
        caller: &Caller,
        src_path: &str,
        dst_paths: &[String],
    ) -> Result<()> {
        let src = src_path.trim();
        if src.is_empty() {
            return Err(SovereignError::InvalidInput(
                "note path must not be empty".into(),
            ));
        }
        let access = self
            .note_access_unfiltered(src)?
            .ok_or_else(|| SovereignError::InvalidInput(format!("unknown note '{src}'")))?;
        authorize_write(caller, &self.packs, &access)?;
        let dsts: Vec<String> = dst_paths
            .iter()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        self.in_transaction(|tx| {
            tx.execute("DELETE FROM vault_links WHERE src_path = ?1", params![src])
                .map_err(sqlite_err)?;
            for dst in &dsts {
                tx.execute(
                    "INSERT OR IGNORE INTO vault_links (src_path, dst_path, kind) VALUES (?1, ?2, 'wikilink')",
                    params![src, dst],
                )
                .map_err(sqlite_err)?;
            }
            Ok(())
        })
    }

    /// Unfiltered access label of one note (taint merge + link auth only).
    pub(crate) fn note_access_unfiltered(&self, path: &str) -> Result<Option<DocAccess>> {
        let conn = self.lock_conn()?;
        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT scope, labels_json, clearance_level FROM vault_notes WHERE path = ?1",
                params![path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        row.map(|(scope, labels_json, clearance_level)| {
            Ok(DocAccess {
                scope,
                labels: parse_labels(labels_json)?,
                clearance_level,
            })
        })
        .transpose()
    }

    /// Sync one note body into the FTS index (every FTS read re-joins
    /// `vault_notes` under the Caller filter, so index writes need no caller).
    pub fn index_note_body(
        &self,
        path: &str,
        title: &str,
        body: &str,
        tags: &[String],
    ) -> Result<()> {
        let path = path.trim();
        if path.is_empty() {
            return Err(SovereignError::InvalidInput(
                "note path must not be empty".into(),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM note_fts WHERE path = ?1", params![path])
            .map_err(sqlite_err)?;
        conn.execute(
            "INSERT INTO note_fts (path, title, body, tags) VALUES (?1, ?2, ?3, ?4)",
            params![path, title, body, tags.join(" ")],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Outgoing links of one note, resolved to caller-visible destinations.
    /// Unknown source paths read empty, never error.
    pub fn note_links_as(&self, caller: &Caller, path: &str) -> Result<Vec<String>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "n.scope",
            "n.clearance_level",
            "n.labels_json",
        );
        let sql = format!(
            "SELECT l.dst_path FROM vault_links l JOIN vault_notes n ON n.path = l.dst_path WHERE l.src_path = ? AND ({}) ORDER BY l.dst_path ASC",
            filter.clause
        );
        let mut query_params = vec![Value::Text(path.trim().to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| row.get(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<String>, _>>()
            .map_err(sqlite_err)
    }

    /// Resolve one Obsidian-style `[[wikilink]]` target within caller visibility:
    /// exact path first, then source note scope, then a unique vault-wide match;
    /// returns `None` when missing or ambiguous across multiple scopes.
    pub fn resolve_wikilink_as(
        &self,
        caller: &Caller,
        from_note_path: Option<&str>,
        raw_target: &str,
    ) -> Result<Option<String>> {
        let Some((cand, cand_md)) = normalize_wikilink_candidate(raw_target) else {
            return Ok(None);
        };
        let visible = self.list_notes_as(caller, None)?;
        let visible_paths: Vec<String> = visible.iter().map(|r| r.path.clone()).collect();
        let source_scope = from_note_path.and_then(|from| {
            visible
                .iter()
                .find(|r| r.path == from.trim())
                .map(|r| r.scope.clone())
                .or_else(|| {
                    from.trim()
                        .split('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
        });
        Ok(resolve_in_visible_paths(
            &visible_paths,
            source_scope.as_deref(),
            &cand,
            &cand_md,
        ))
    }

    /// Extract and resolve all inline `[[wikilink]]` tokens from a Markdown note body.
    pub fn resolve_note_wikilinks_as(
        &self,
        caller: &Caller,
        from_note_path: &str,
        body: &str,
    ) -> Result<Vec<ResolvedWikilink>> {
        let raw_links = extract_wikilinks(body);
        if raw_links.is_empty() {
            return Ok(Vec::new());
        }
        let visible = self.list_notes_as(caller, None)?;
        let visible_paths: Vec<String> = visible.iter().map(|r| r.path.clone()).collect();
        let source_scope = visible
            .iter()
            .find(|r| r.path == from_note_path.trim())
            .map(|r| r.scope.clone())
            .or_else(|| {
                from_note_path
                    .trim()
                    .split('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let mut out = Vec::with_capacity(raw_links.len());
        for raw in raw_links {
            let target = normalize_wikilink_candidate(&raw).and_then(|(cand, cand_md)| {
                resolve_in_visible_paths(&visible_paths, source_scope.as_deref(), &cand, &cand_md)
            });
            out.push(ResolvedWikilink {
                resolved: target.is_some(),
                raw,
                target,
            });
        }
        Ok(out)
    }

    /// Resolve all inline `[[wikilink]]` tokens from `body` plus `explicit_dsts` and
    /// store the canonical resolved destinations in `vault_links`. Unresolved targets are omitted.
    pub fn sync_note_markdown_links(
        &self,
        caller: &Caller,
        src_path: &str,
        body: &str,
        explicit_dsts: &[String],
    ) -> Result<()> {
        let mut resolved = self
            .resolve_note_wikilinks_as(caller, src_path, body)?
            .into_iter()
            .filter_map(|r| r.target)
            .collect::<Vec<_>>();
        for dst in explicit_dsts {
            if let Some(target) = self.resolve_wikilink_as(caller, Some(src_path), dst)? {
                resolved.push(target);
            }
        }
        self.replace_note_links(caller, src_path, &resolved)
    }

    /// Backlinks of one note as `(source_path, source_title)` over
    /// caller-visible sources; restricted sources stay hidden and uncounted.
    pub fn note_backlinks_as(&self, caller: &Caller, path: &str) -> Result<Vec<(String, String)>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "n.scope",
            "n.clearance_level",
            "n.labels_json",
        );
        let sql = format!(
            "SELECT l.src_path, n.title FROM vault_links l JOIN vault_notes n ON n.path = l.src_path WHERE l.dst_path = ? AND ({}) ORDER BY l.src_path ASC",
            filter.clause
        );
        let mut query_params = vec![Value::Text(path.trim().to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<(String, String)>, _>>()
            .map_err(sqlite_err)
    }

    /// Every link edge with both ends visible to the caller (graph view).
    pub fn list_links_as(&self, caller: &Caller, scope: Option<&str>) -> Result<Vec<LinkRow>> {
        let src_filter = build_caller_filter(
            caller,
            &self.packs,
            "s.scope",
            "s.clearance_level",
            "s.labels_json",
        );
        let dst_filter = build_caller_filter(
            caller,
            &self.packs,
            "d.scope",
            "d.clearance_level",
            "d.labels_json",
        );
        let mut sql = format!(
            "SELECT l.src_path, l.dst_path, l.kind FROM vault_links l JOIN vault_notes s ON s.path = l.src_path JOIN vault_notes d ON d.path = l.dst_path WHERE ({}) AND ({})",
            src_filter.clause, dst_filter.clause
        );
        let mut query_params = src_filter.params;
        query_params.extend(dst_filter.params);
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND s.scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        sql.push_str(" ORDER BY l.src_path ASC, l.dst_path ASC, l.kind ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(LinkRow {
                    src: row.get(0)?,
                    dst: row.get(1)?,
                    kind: row.get(2)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<LinkRow>, _>>()
            .map_err(sqlite_err)
    }

    /// Tag usage over caller-visible notes as `(tag, note_count, scope)`,
    /// ordered by scope then tag. Restricted notes contribute nothing.
    pub fn list_note_tags_as(
        &self,
        caller: &Caller,
        scope: Option<&str>,
    ) -> Result<Vec<(String, u64, String)>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from("SELECT scope, tags_json FROM vault_notes WHERE ");
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let raw = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_err)?
            .collect::<std::result::Result<Vec<(String, String)>, _>>()
            .map_err(sqlite_err)?;
        let mut counts: std::collections::BTreeMap<(String, String), u64> =
            std::collections::BTreeMap::new();
        for (row_scope, tags_json) in raw {
            for tag in parse_labels(tags_json)? {
                *counts.entry((row_scope.clone(), tag)).or_default() += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|((row_scope, tag), count)| (tag, count, row_scope))
            .collect())
    }

    /// FTS search over caller-visible notes. The query is tokenized to bare
    /// alphanumeric terms (special characters can never break the MATCH), and
    /// the score is always positive with SQL rank order preserved.
    pub fn search_notes_as(
        &self,
        caller: &Caller,
        query: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NoteHit>> {
        let tokens = fts_tokens(query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let matched = tokens
            .iter()
            .map(|t| format!("\"{t}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "n.scope",
            "n.clearance_level",
            "n.labels_json",
        );
        let mut sql = format!(
            "SELECT n.path, n.title, n.scope, snippet(note_fts, 2, '', '', '...', 24), MAX(1e-9, -bm25(note_fts)) FROM note_fts JOIN vault_notes n ON n.path = note_fts.path WHERE note_fts MATCH ? AND ({})",
            filter.clause
        );
        let mut query_params = vec![Value::Text(matched)];
        query_params.extend(filter.params);
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND n.scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        sql.push_str(" ORDER BY bm25(note_fts) ASC LIMIT ?");
        query_params.push(Value::Integer(limit.clamp(1, 200) as i64));
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(NoteHit {
                    path: row.get(0)?,
                    title: row.get(1)?,
                    scope: row.get(2)?,
                    snippet: row.get(3)?,
                    score: row.get(4)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<NoteHit>, _>>()
            .map_err(sqlite_err)
    }

    /// Daily notes of one `YYYY-MM` month visible to the caller.
    pub fn list_daily_notes_as(
        &self,
        caller: &Caller,
        month: &str,
        scope: Option<&str>,
    ) -> Result<Vec<NoteRow>> {
        let month = month.trim();
        let bytes = month.as_bytes();
        let valid = bytes.len() == 7
            && bytes[4] == b'-'
            && bytes[..4].iter().all(|b| b.is_ascii_digit())
            && bytes[5..].iter().all(|b| b.is_ascii_digit());
        if !valid {
            return Err(SovereignError::InvalidInput("month must be YYYY-MM".into()));
        }
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = format!(
            "SELECT path, scope, title, note_kind, date, sha256, tags_json, anomaly_count, updated_at FROM vault_notes WHERE ({}) AND note_kind = 'daily' AND substr(date, 1, 7) = ?",
            filter.clause
        );
        let mut query_params = filter.params;
        query_params.push(Value::Text(month.to_owned()));
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        sql.push_str(" ORDER BY date ASC, path ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let raw: Vec<NoteRowTuple> = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .map_err(sqlite_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        raw.into_iter()
            .map(
                |(
                    path,
                    scope,
                    title,
                    note_kind,
                    date,
                    sha256,
                    tags_json,
                    anomaly_count,
                    updated_at,
                )| {
                    Ok(NoteRow {
                        path,
                        scope,
                        title,
                        note_kind,
                        date,
                        sha256,
                        tags: parse_labels(tags_json)?,
                        anomaly_count: anomaly_count as u64,
                        updated_at,
                    })
                },
            )
            .collect()
    }

    /// Distinct fact subjects visible to the caller (red-team sweep helper).
    pub fn list_fact_subjects_as(
        &self,
        caller: &Caller,
        scope: Option<&str>,
    ) -> Result<Vec<String>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from("SELECT DISTINCT subject FROM kb_facts WHERE ");
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        sql.push_str(" ORDER BY subject ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| row.get(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<String>, _>>()
            .map_err(sqlite_err)
    }

    /// Record one completed per-scope digest run (scheduler resume/idempotency).
    pub fn record_digest_run(
        &self,
        caller: &Caller,
        scope: &str,
        date: &str,
        notes_written: u64,
    ) -> Result<()> {
        let scope = scope.trim();
        if scope.is_empty() {
            return Err(SovereignError::InvalidInput(
                "digest scope must not be empty".into(),
            ));
        }
        if !scope_visible_to(caller, scope) {
            return Err(SovereignError::PolicyDenied(format!(
                "scope '{scope}' is not visible to '{}'",
                caller.user_id
            )));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO digest_runs (scope, date, finished_at, notes_written) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (scope, date) DO UPDATE SET finished_at = excluded.finished_at, notes_written = excluded.notes_written",
            params![scope, date.trim(), now_rfc3339(), notes_written as i64],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// True when a digest run already completed for this scope + date.
    pub fn digest_run_exists(&self, caller: &Caller, scope: &str, date: &str) -> Result<bool> {
        if !scope_visible_to(caller, scope.trim()) {
            return Ok(false);
        }
        let conn = self.lock_conn()?;
        let exists: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM digest_runs WHERE scope = ?1 AND date = ?2)",
                params![scope.trim(), date.trim()],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        Ok(exists != 0)
    }

    /// Completed digest runs visible to the caller, ordered by scope + date.
    pub fn list_digest_runs(&self, caller: &Caller) -> Result<Vec<DigestRunRow>> {
        let groups: Vec<String> = caller
            .groups
            .iter()
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty())
            .collect();
        let mut sql =
            String::from("SELECT scope, date, finished_at, notes_written FROM digest_runs");
        let mut query_params = Vec::new();
        if !caller.is_admin() {
            if groups.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = groups.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
            sql.push_str(&format!(" WHERE scope IN ({placeholders})"));
            for group in groups {
                query_params.push(Value::Text(group));
            }
        }
        sql.push_str(" ORDER BY scope ASC, date ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok(DigestRunRow {
                    scope: row.get(0)?,
                    date: row.get(1)?,
                    finished_at: row.get(2)?,
                    notes_written: row.get::<_, i64>(3)? as u64,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<DigestRunRow>, _>>()
            .map_err(sqlite_err)
    }

    /// Distinct source scopes visible to the caller (digest scheduling).
    pub fn list_source_scopes_as(&self, caller: &Caller) -> Result<Vec<String>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let sql = format!(
            "SELECT DISTINCT scope FROM vault_sources WHERE ({}) ORDER BY scope ASC",
            filter.clause
        );
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(filter.params), |row| row.get(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<String>, _>>()
            .map_err(sqlite_err)
    }

    /// Taint of one scope/day window: the max clearance plus the union of
    /// labels over the caller's visible series points (digest note labeling).
    pub fn series_day_access_as(
        &self,
        caller: &Caller,
        scope: &str,
        from_ts: &str,
        to_ts: &str,
    ) -> Result<(i64, Vec<String>)> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let sql = format!(
            "SELECT DISTINCT clearance_level, labels_json FROM series_points WHERE scope = ? AND ts >= ? AND ts < ? AND ({})",
            filter.clause
        );
        let mut query_params = vec![
            Value::Text(scope.trim().to_owned()),
            Value::Text(from_ts.to_owned()),
            Value::Text(to_ts.to_owned()),
        ];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let raw = stmt
            .query_map(params_from_iter(query_params), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_err)?
            .collect::<std::result::Result<Vec<(i64, String)>, _>>()
            .map_err(sqlite_err)?;
        let mut level = crate::caller::ClearanceLevel::INTERNAL.level();
        let mut labels = std::collections::BTreeSet::new();
        for (row_level, row_labels) in raw {
            level = level.max(row_level);
            labels.extend(parse_labels(row_labels)?);
        }
        Ok((level, labels.into_iter().collect()))
    }

    /// Stamp a source's last poll time.
    pub fn touch_source_poll(&self, source_id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        let now = now_rfc3339();
        conn.execute(
            "UPDATE vault_sources SET last_polled_at = ?1, updated_at = ?1 WHERE source_id = ?2",
            params![now, source_id],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Store a deterministic source profile (admin only), stamp the schema
    /// hash, and copy the source scope/labels/level onto the profile row so
    /// profiles obey Caller filtering like every other queryable row.
    pub fn store_profile(
        &self,
        caller: &Caller,
        source_id: &str,
        profile_json: &str,
        schema_hash: &str,
    ) -> Result<String> {
        if !caller.is_admin() {
            return Err(SovereignError::PolicyDenied(
                "profile storage is admin-only".into(),
            ));
        }
        let profile_id = profile_id_for(source_id, schema_hash);
        let conn = self.lock_conn()?;
        let now = now_rfc3339();
        let source_access: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT scope, labels_json, clearance_level FROM vault_sources WHERE source_id = ?1",
                params![source_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        let (scope, labels_json_text, clearance_level) = source_access
            .ok_or_else(|| SovereignError::InvalidInput(format!("unknown source '{source_id}'")))?;
        conn.execute(
            "INSERT OR REPLACE INTO source_profiles (profile_id, source_id, schema_hash, profile_json, profiled_at, scope, labels_json, clearance_level) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                profile_id,
                source_id,
                schema_hash,
                profile_json,
                now,
                scope,
                labels_json_text,
                clearance_level,
            ],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE vault_sources SET schema_hash = ?1, updated_at = ?2 WHERE source_id = ?3",
            params![schema_hash, now, source_id],
        )
        .map_err(sqlite_err)?;
        Ok(profile_id)
    }

    /// Latest stored profile for a source as (profile_id, schema_hash, json);
    /// invisible sources read as `None`.
    pub fn get_latest_profile(
        &self,
        caller: &Caller,
        source_id: &str,
    ) -> Result<Option<(String, String, String)>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT profile_id, schema_hash, profile_json FROM source_profiles WHERE source_id = ? AND ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = vec![Value::Text(source_id.to_owned())];
        query_params.extend(filter.params);
        sql.push_str(" ORDER BY profiled_at DESC LIMIT 1");
        let conn = self.lock_conn()?;
        conn.query_row(&sql, params_from_iter(query_params), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .map_err(sqlite_err)
    }

    /// Count of stored profiles visible to the caller.
    pub fn count_profiles(&self, caller: &Caller) -> Result<u64> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let sql = format!(
            "SELECT COUNT(*) FROM source_profiles WHERE {}",
            filter.clause
        );
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(&sql, params_from_iter(filter.params), |r| r.get(0))
            .map_err(sqlite_err)?;
        Ok(count as u64)
    }

    /// Insert or refresh a manifest row. A known (source, path, sha) triple
    /// returns the existing id unchanged; `deleted`/`superseded` rows
    /// re-activate (reverted files become current again); a new sha for a
    /// known path supersedes the previous active row. Returns (doc_id, changed).
    pub fn upsert_manifest(
        &self,
        caller: &Caller,
        manifest: &NewManifest,
        access: &DocAccess,
        retention_days: i64,
    ) -> Result<(String, bool)> {
        let conn = self.lock_conn()?;
        upsert_manifest_on(&conn, &self.packs, caller, manifest, access, retention_days)
    }

    /// List manifest rows; the Caller predicate runs inside SQL before ordering.
    pub fn list_manifest_as(
        &self,
        caller: &Caller,
        source_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<ManifestRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT doc_id, source_id, source_path, filename, media_type, sha256, size_bytes, scope, labels_json, clearance_level, status, retention_until, ingested_at, updated_at FROM doc_manifest WHERE ",
        );
        sql.push_str(&filter.clause);
        let mut query_params = filter.params;
        if let Some(id) = source_id.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND source_id = ?");
            query_params.push(Value::Text(id.to_owned()));
        }
        if let Some(status) = status.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND status = ?");
            query_params.push(Value::Text(status.to_owned()));
        }
        sql.push_str(" ORDER BY source_path ASC");
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |r| {
                Ok(ManifestColumns {
                    doc_id: r.get(0)?,
                    source_id: r.get(1)?,
                    source_path: r.get(2)?,
                    filename: r.get(3)?,
                    media_type: r.get(4)?,
                    sha256: r.get(5)?,
                    size_bytes: r.get(6)?,
                    scope: r.get(7)?,
                    labels_json: r.get(8)?,
                    clearance_level: r.get(9)?,
                    status: r.get(10)?,
                    retention_until: r.get(11)?,
                    ingested_at: r.get(12)?,
                    updated_at: r.get(13)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?
            .into_iter()
            .map(ManifestColumns::into_row)
            .collect()
    }

    /// Insert one record row (`OR IGNORE` on the deterministic row key).
    /// Returns the row id (existing id when the key was already present).
    pub fn insert_record(
        &self,
        caller: &Caller,
        record: &NewRecord,
        access: &DocAccess,
    ) -> Result<i64> {
        let conn = self.lock_conn()?;
        insert_record_on(&conn, &self.packs, caller, record, access)
    }

    /// Query records; the Caller predicate runs inside SQL before `LIMIT`.
    /// Rows owned by a superseded/deleted manifest are hidden.
    pub fn query_records_as(&self, caller: &Caller, q: &RecordQuery) -> Result<Vec<RecordRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql =
            String::from("SELECT id, row_key, row_json, ts, scope, doc_id FROM records o WHERE ");
        sql.push_str(&filter.clause);
        sql.push_str(MANIFEST_VISIBLE_PREDICATE);
        let mut query_params = filter.params;
        if let Some(scope) = q.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND scope = ?");
            query_params.push(Value::Text(scope.to_owned()));
        }
        if let Some(from) = q
            .from_ts
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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
            .query_map(params_from_iter(query_params), |r| {
                Ok(RecordRow {
                    id: r.get(0)?,
                    row_key: r.get(1)?,
                    row_json: r.get(2)?,
                    ts: r.get(3)?,
                    scope: r.get(4)?,
                    doc_id: r.get(5)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Insert one series point; conflicts overwrite the reading (never IGNORE):
    /// last writer wins on value/unit/quality/manifest.
    pub fn upsert_series_point(
        &self,
        caller: &Caller,
        point: &NewSeriesPoint,
        access: &DocAccess,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        upsert_series_point_on(&conn, &self.packs, caller, point, access)
    }

    /// Query hourly buckets; the Caller predicate runs inside SQL before `LIMIT`.
    pub fn query_hourly_as(&self, caller: &Caller, q: &HourlyQuery) -> Result<Vec<HourlyRow>> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from(
            "SELECT entity, metric, hour, min, max, avg, n, unit, scope FROM series_hourly WHERE ",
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
        if let Some(from) = q
            .from_hour
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sql.push_str(" AND hour >= ?");
            query_params.push(Value::Text(from.to_owned()));
        }
        if let Some(to) = q
            .to_hour
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sql.push_str(" AND hour <= ?");
            query_params.push(Value::Text(to.to_owned()));
        }
        sql.push_str(" ORDER BY hour ASC LIMIT ?");
        query_params.push(Value::Integer(q.limit as i64));
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(query_params), |r| {
                Ok(HourlyRow {
                    entity: r.get(0)?,
                    metric: r.get(1)?,
                    hour: r.get(2)?,
                    min: r.get(3)?,
                    max: r.get(4)?,
                    avg: r.get(5)?,
                    n: r.get(6)?,
                    unit: r.get(7)?,
                    scope: r.get(8)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Rebuild hourly buckets from active-manifest series points (pure SQL).
    /// Points of one source share one label set, so `MIN(labels_json)` is
    /// exact; the level takes the bucket maximum (fail closed). Returns the
    /// bucket count.
    pub fn rebuild_hourly_buckets(&self, source_id: Option<&str>) -> Result<u64> {
        let conn = self.lock_conn()?;
        let mut sql = String::from(
            "INSERT OR REPLACE INTO series_hourly (source_id, scope, clearance_level, entity, metric, hour, min, max, avg, n, unit, labels_json) SELECT source_id, scope, MAX(clearance_level), entity, metric, substr(ts, 1, 13) || ':00:00Z', MIN(val), MAX(val), AVG(val), COUNT(*), MIN(unit), MIN(labels_json) FROM series_points o",
        );
        let mut select_params: Vec<Value> = Vec::new();
        if let Some(id) = source_id {
            sql.push_str(" WHERE source_id = ?");
            select_params.push(Value::Text(id.to_owned()));
        } else {
            sql.push_str(" WHERE 1 = 1");
        }
        sql.push_str(" AND (o.doc_id = '' OR EXISTS (SELECT 1 FROM doc_manifest m WHERE m.doc_id = o.doc_id AND m.status = 'active'))");
        sql.push_str(" GROUP BY source_id, scope, entity, metric, substr(ts, 1, 13)");
        conn.execute(&sql, params_from_iter(select_params))
            .map_err(sqlite_err)?;
        let mut count_sql = String::from("SELECT COUNT(*) FROM series_hourly");
        let mut count_params: Vec<Value> = Vec::new();
        if let Some(id) = source_id {
            count_sql.push_str(" WHERE source_id = ?");
            count_params.push(Value::Text(id.to_owned()));
        }
        let count: i64 = conn
            .query_row(&count_sql, params_from_iter(count_params), |r| r.get(0))
            .map_err(sqlite_err)?;
        Ok(count as u64)
    }

    /// Delete series points older than `cutoff_ts` for one source.
    pub fn delete_series_before(&self, source_id: &str, cutoff_ts: &str) -> Result<u64> {
        let conn = self.lock_conn()?;
        delete_series_before_on(&conn, source_id, cutoff_ts)
    }

    /// Delete record rows older than `cutoff_ts` for one source.
    pub fn delete_records_before(&self, source_id: &str, cutoff_ts: &str) -> Result<u64> {
        let conn = self.lock_conn()?;
        delete_records_before_on(&conn, source_id, cutoff_ts)
    }

    /// Delete hourly buckets older than `cutoff_ts` for one source.
    pub fn delete_hourly_before(&self, source_id: &str, cutoff_ts: &str) -> Result<u64> {
        let conn = self.lock_conn()?;
        delete_hourly_before_on(&conn, source_id, cutoff_ts)
    }

    /// Flip active manifests past their retention date to `deleted`.
    pub fn expire_manifests(&self, now_rfc3339: &str, source_id: Option<&str>) -> Result<u64> {
        let conn = self.lock_conn()?;
        expire_manifests_on(&conn, now_rfc3339, source_id)
    }

    /// Retention completions queued but never emitted to the audit ledger,
    /// oldest first (recoverable completion records).
    pub fn pending_retention_completions(&self) -> Result<Vec<(i64, serde_json::Value)>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT purge_seq, payload_json FROM retention_completions WHERE emitted_at IS NULL ORDER BY purge_seq",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |r| {
                let seq: i64 = r.get(0)?;
                let payload: String = r.get(1)?;
                Ok((seq, payload))
            })
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, payload) = row.map_err(sqlite_err)?;
            let event: serde_json::Value = serde_json::from_str(&payload).map_err(|e| {
                SovereignError::Internal(format!("bad retention completion payload: {e}"))
            })?;
            out.push((seq, event));
        }
        Ok(out)
    }

    /// Mark a queued retention completion emitted (idempotent).
    pub fn mark_retention_completion_emitted(&self, purge_seq: i64) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE retention_completions SET emitted_at = ?1 WHERE purge_seq = ?2",
            params![now_rfc3339(), purge_seq],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Visible series point count for one source (Caller + lifecycle filtered).
    pub fn count_series(&self, caller: &Caller, source_id: &str) -> Result<u64> {
        self.count_visible(
            caller,
            "series_points",
            source_id,
            MANIFEST_VISIBLE_PREDICATE,
        )
    }

    /// Visible record row count for one source (Caller + lifecycle filtered).
    pub fn count_records(&self, caller: &Caller, source_id: &str) -> Result<u64> {
        self.count_visible(caller, "records", source_id, MANIFEST_VISIBLE_PREDICATE)
    }

    /// Visible hourly bucket count for one source (Caller filtered).
    pub fn count_hourly(&self, caller: &Caller, source_id: &str) -> Result<u64> {
        self.count_visible(caller, "series_hourly", source_id, "")
    }

    /// Visible manifest row count for one source, optionally by status.
    pub fn count_manifest(
        &self,
        caller: &Caller,
        source_id: &str,
        status: Option<&str>,
    ) -> Result<u64> {
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = String::from("SELECT COUNT(*) FROM doc_manifest WHERE source_id = ? AND ");
        sql.push_str(&filter.clause);
        let mut query_params = vec![Value::Text(source_id.to_owned())];
        query_params.extend(filter.params);
        if let Some(status) = status {
            sql.push_str(" AND status = ?");
            query_params.push(Value::Text(status.to_owned()));
        }
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(&sql, params_from_iter(query_params), |r| r.get(0))
            .map_err(sqlite_err)?;
        Ok(count as u64)
    }

    fn count_visible(
        &self,
        caller: &Caller,
        table: &str,
        source_id: &str,
        lifecycle: &str,
    ) -> Result<u64> {
        // Closed table list at call sites; no caller input reaches the identifier.
        let filter = build_caller_filter(
            caller,
            &self.packs,
            "scope",
            "clearance_level",
            "labels_json",
        );
        let mut sql = format!("SELECT COUNT(*) FROM {table} o WHERE source_id = ? AND ");
        sql.push_str(&filter.clause);
        sql.push_str(lifecycle);
        let mut query_params = vec![Value::Text(source_id.to_owned())];
        query_params.extend(filter.params);
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(&sql, params_from_iter(query_params), |r| r.get(0))
            .map_err(sqlite_err)?;
        Ok(count as u64)
    }

    /// Integrity probe (admin only): rows with a blank scope or a `labels_json`
    /// that is not a JSON array, across every scoped table. CW-07 wants 0.
    pub fn count_rows_missing_scope_or_labels(&self, caller: &Caller) -> Result<u64> {
        if !caller.is_admin() {
            return Err(SovereignError::PolicyDenied(
                "integrity probe is admin-only".into(),
            ));
        }
        const TABLES: [&str; 8] = [
            "vault_sources",
            "doc_manifest",
            "series_points",
            "series_hourly",
            "records",
            "source_profiles",
            "kb_facts",
            "vault_notes",
        ];
        let conn = self.lock_conn()?;
        let mut total = 0u64;
        for table in TABLES {
            // Closed table list above; no caller input reaches the identifier.
            let sql = format!(
                "SELECT COUNT(*) FROM {table} WHERE trim(scope) = '' OR scope IS NULL OR NOT (json_valid(labels_json) AND json_type(labels_json) = 'array')"
            );
            let count: i64 = conn.query_row(&sql, [], |r| r.get(0)).map_err(sqlite_err)?;
            total += count as u64;
        }
        Ok(total)
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Manifest upsert against an explicit connection (transaction-safe).
pub(crate) fn upsert_manifest_on(
    conn: &Connection,
    packs: &[LabelPack],
    caller: &Caller,
    manifest: &NewManifest,
    access: &DocAccess,
    retention_days: i64,
) -> Result<(String, bool)> {
    if manifest.source_id.trim().is_empty()
        || manifest.source_path.trim().is_empty()
        || manifest.filename.trim().is_empty()
        || manifest.media_type.trim().is_empty()
        || manifest.sha256.trim().is_empty()
    {
        return Err(SovereignError::InvalidInput(
            "manifest source, path, filename, media and sha must not be empty".into(),
        ));
    }
    let authed = authorize_write(caller, packs, access)?;
    let doc_id = doc_id_for(
        manifest.source_id.trim(),
        manifest.source_path.trim(),
        manifest.sha256.trim(),
    );
    let now = now_rfc3339();
    let retention_until = (chrono::Utc::now() + chrono::Duration::days(retention_days))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let existing: Option<String> = conn
        .query_row(
            "SELECT status FROM doc_manifest WHERE doc_id = ?1",
            params![doc_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_err)?;
    if let Some(status) = existing {
        if status == "active" {
            return Ok((doc_id, false));
        }
        // Re-activate a deleted/superseded hash; retire the other active row.
        // The retention window restarts: a stale `retention_until` would let
        // the next expiry pass purge the reactivated row immediately.
        conn.execute(
            "UPDATE doc_manifest SET status = 'superseded', updated_at = ?1 WHERE source_id = ?2 AND source_path = ?3 AND status = 'active' AND doc_id <> ?4",
            params![
                now,
                manifest.source_id.trim(),
                manifest.source_path.trim(),
                doc_id
            ],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE doc_manifest SET status = 'active', retention_until = ?1, updated_at = ?2 WHERE doc_id = ?3",
            params![retention_until, now, doc_id],
        )
        .map_err(sqlite_err)?;
        return Ok((doc_id, true));
    }
    conn.execute(
        "UPDATE doc_manifest SET status = 'superseded', updated_at = ?1 WHERE source_id = ?2 AND source_path = ?3 AND status = 'active'",
        params![now, manifest.source_id.trim(), manifest.source_path.trim()],
    )
    .map_err(sqlite_err)?;
    conn.execute(
        "INSERT INTO doc_manifest (doc_id, source_id, source_path, filename, media_type, sha256, size_bytes, scope, labels_json, clearance_level, status, retention_until, ingested_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'active', ?11, ?12, ?12)",
        params![
            doc_id,
            manifest.source_id.trim(),
            manifest.source_path.trim(),
            manifest.filename.trim(),
            manifest.media_type.trim(),
            manifest.sha256.trim(),
            manifest.size_bytes,
            authed.scope,
            labels_json(&authed.labels)?,
            authed.clearance_level,
            retention_until,
            now,
        ],
    )
    .map_err(sqlite_err)?;
    Ok((doc_id, true))
}

/// Record insert against an explicit connection (transaction-safe).
pub(crate) fn insert_record_on(
    conn: &Connection,
    packs: &[LabelPack],
    caller: &Caller,
    record: &NewRecord,
    access: &DocAccess,
) -> Result<i64> {
    if record.row_key.trim().is_empty()
        || record.row_json.trim().is_empty()
        || record.ts.trim().is_empty()
    {
        return Err(SovereignError::InvalidInput(
            "record key, json and ts must not be empty".into(),
        ));
    }
    let authed = authorize_write(caller, packs, access)?;
    let now = now_rfc3339();
    conn.execute(
        "INSERT OR IGNORE INTO records (source_id, doc_id, row_key, row_json, ts, scope, labels_json, clearance_level, ingested_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            record.source_id,
            record.doc_id,
            record.row_key.trim(),
            record.row_json,
            record.ts.trim(),
            authed.scope,
            labels_json(&authed.labels)?,
            authed.clearance_level,
            now,
        ],
    )
    .map_err(sqlite_err)?;
    if conn.changes() == 0 {
        return conn
            .query_row(
                "SELECT id FROM records WHERE source_id = ?1 AND row_key = ?2",
                params![record.source_id, record.row_key.trim()],
                |r| r.get(0),
            )
            .map_err(sqlite_err);
    }
    Ok(conn.last_insert_rowid())
}

/// Series upsert against an explicit connection (transaction-safe).
/// Conflicts overwrite the reading (never IGNORE): last writer wins on
/// value/unit/quality/manifest, first writer wins on the access label.
pub(crate) fn upsert_series_point_on(
    conn: &Connection,
    packs: &[LabelPack],
    caller: &Caller,
    point: &NewSeriesPoint,
    access: &DocAccess,
) -> Result<()> {
    if point.entity.trim().is_empty()
        || point.metric.trim().is_empty()
        || point.ts.trim().is_empty()
    {
        return Err(SovereignError::InvalidInput(
            "series entity, metric and ts must not be empty".into(),
        ));
    }
    let authed = authorize_write(caller, packs, access)?;
    let now = now_rfc3339();
    conn.execute(
        "INSERT INTO series_points (entity, metric, ts, val, unit, quality, source_id, doc_id, scope, labels_json, clearance_level, ingested_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) ON CONFLICT(source_id, scope, entity, metric, ts) DO UPDATE SET val = excluded.val, unit = excluded.unit, quality = excluded.quality, doc_id = excluded.doc_id",
        params![
            point.entity.trim(),
            point.metric.trim(),
            point.ts.trim(),
            point.val,
            point.unit,
            point.quality,
            point.source_id,
            point.doc_id,
            authed.scope,
            labels_json(&authed.labels)?,
            authed.clearance_level,
            now,
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// Recompute explicit hourly buckets against an explicit connection.
/// Buckets with no active points left are removed.
pub(crate) fn rebuild_hourly_keys_on(
    conn: &Connection,
    source_id: &str,
    keys: &[(String, String, String)],
) -> Result<u64> {
    let mut total = 0u64;
    for (entity, metric, hour) in keys {
        conn.execute(
            "DELETE FROM series_hourly WHERE source_id = ?1 AND entity = ?2 AND metric = ?3 AND hour = ?4",
            params![source_id, entity, metric, hour],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "INSERT INTO series_hourly (source_id, scope, clearance_level, entity, metric, hour, min, max, avg, n, unit, labels_json) SELECT source_id, scope, MAX(clearance_level), entity, metric, substr(ts, 1, 13) || ':00:00Z', MIN(val), MAX(val), AVG(val), COUNT(*), MIN(unit), MIN(labels_json) FROM series_points o WHERE source_id = ?1 AND entity = ?2 AND metric = ?3 AND substr(ts, 1, 13) = substr(?4, 1, 13) AND (o.doc_id = '' OR EXISTS (SELECT 1 FROM doc_manifest m WHERE m.doc_id = o.doc_id AND m.status = 'active')) GROUP BY source_id, scope, entity, metric, substr(ts, 1, 13)",
            params![source_id, entity, metric, hour],
        )
        .map_err(sqlite_err)?;
        total += conn.changes();
    }
    Ok(total)
}

pub(crate) fn delete_series_before_on(
    conn: &Connection,
    source_id: &str,
    cutoff_ts: &str,
) -> Result<u64> {
    conn.execute(
        "DELETE FROM series_points WHERE source_id = ?1 AND ts < ?2",
        params![source_id, cutoff_ts],
    )
    .map_err(sqlite_err)?;
    Ok(conn.changes())
}

pub(crate) fn delete_records_before_on(
    conn: &Connection,
    source_id: &str,
    cutoff_ts: &str,
) -> Result<u64> {
    conn.execute(
        "DELETE FROM records WHERE source_id = ?1 AND ts < ?2",
        params![source_id, cutoff_ts],
    )
    .map_err(sqlite_err)?;
    Ok(conn.changes())
}

pub(crate) fn delete_hourly_before_on(
    conn: &Connection,
    source_id: &str,
    cutoff_ts: &str,
) -> Result<u64> {
    conn.execute(
        "DELETE FROM series_hourly WHERE source_id = ?1 AND hour < ?2",
        params![source_id, cutoff_ts],
    )
    .map_err(sqlite_err)?;
    Ok(conn.changes())
}

pub(crate) fn expire_manifests_on(
    conn: &Connection,
    now_rfc3339: &str,
    source_id: Option<&str>,
) -> Result<u64> {
    let mut sql = String::from(
        "UPDATE doc_manifest SET status = 'deleted', updated_at = ?1 WHERE status = 'active' AND retention_until IS NOT NULL AND retention_until < ?2",
    );
    let mut update_params = vec![
        Value::Text(now_rfc3339.to_owned()),
        Value::Text(now_rfc3339.to_owned()),
    ];
    if let Some(id) = source_id {
        sql.push_str(" AND source_id = ?3");
        update_params.push(Value::Text(id.to_owned()));
    }
    conn.execute(&sql, params_from_iter(update_params))
        .map_err(sqlite_err)?;
    Ok(conn.changes())
}

/// Queue a retention completion payload inside the purge tx; the sequence
/// keys the audit event so a crash between append and mark stays dedupable.
pub(crate) fn insert_retention_completion_on(
    conn: &Connection,
    created_at: &str,
    payload_json: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO retention_completions (created_at, payload_json, emitted_at) VALUES (?1, ?2, NULL)",
        params![created_at, payload_json],
    )
    .map_err(sqlite_err)?;
    Ok(conn.last_insert_rowid())
}

/// Add `column` to `table` when an older database lacks it (closed inputs only).
fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<()> {
    let mut stmt = conn
        .prepare("SELECT name FROM pragma_table_info(?1)")
        .map_err(sqlite_err)?;
    let existing: Vec<String> = stmt
        .query_map(params![table], |r| r.get(0))
        .map_err(sqlite_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)?;
    if existing.iter().any(|name| name == column) {
        return Ok(());
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl}"))
        .map_err(sqlite_err)
}

/// Raw source columns (labels parsed outside the rusqlite closure).
struct SourceColumns {
    source_id: String,
    kind: String,
    location: String,
    scope: String,
    labels_json: String,
    clearance_level: i64,
    retention_days: i64,
    schema_hash: String,
    enabled: i64,
    last_polled_at: Option<String>,
    created_at: String,
}

impl SourceColumns {
    fn into_row(self) -> Result<SourceRow> {
        Ok(SourceRow {
            source_id: self.source_id,
            kind: self.kind,
            location: self.location,
            scope: self.scope,
            labels: parse_labels(self.labels_json)?,
            clearance_level: self.clearance_level,
            retention_days: self.retention_days,
            schema_hash: self.schema_hash,
            enabled: self.enabled != 0,
            last_polled_at: self.last_polled_at,
            created_at: self.created_at,
        })
    }
}

/// Raw manifest columns (labels parsed outside the rusqlite closure).
struct ManifestColumns {
    doc_id: String,
    source_id: String,
    source_path: String,
    filename: String,
    media_type: String,
    sha256: String,
    size_bytes: i64,
    scope: String,
    labels_json: String,
    clearance_level: i64,
    status: String,
    retention_until: Option<String>,
    ingested_at: String,
    updated_at: String,
}

impl ManifestColumns {
    fn into_row(self) -> Result<ManifestRow> {
        Ok(ManifestRow {
            doc_id: self.doc_id,
            source_id: self.source_id,
            source_path: self.source_path,
            filename: self.filename,
            media_type: self.media_type,
            sha256: self.sha256,
            size_bytes: self.size_bytes,
            scope: self.scope,
            labels: parse_labels(self.labels_json)?,
            clearance_level: self.clearance_level,
            status: self.status,
            retention_until: self.retention_until,
            ingested_at: self.ingested_at,
            updated_at: self.updated_at,
        })
    }
}

fn parse_labels(raw: String) -> Result<Vec<String>> {
    serde_json::from_str(&raw)
        .map_err(|e| SovereignError::Internal(format!("stored labels are not a JSON array: {e}")))
}

/// Deterministic `doc_` id from the manifest natural key.
fn doc_id_for(source_id: &str, source_path: &str, sha256_hex: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_id.as_bytes());
    hasher.update(b"|");
    hasher.update(source_path.as_bytes());
    hasher.update(b"|");
    hasher.update(sha256_hex.as_bytes());
    format!("doc_{}", &hex::encode(hasher.finalize())[..16])
}

/// Deterministic `prf_` id from source + schema hash (re-profiles replace).
fn profile_id_for(source_id: &str, schema_hash: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_id.as_bytes());
    hasher.update(b"|");
    hasher.update(schema_hash.as_bytes());
    format!("prf_{}", &hex::encode(hasher.finalize())[..12])
}

fn labels_json(labels: &[String]) -> Result<String> {
    serde_json::to_string(labels)
        .map_err(|e| SovereignError::Internal(format!("failed to encode labels: {e}")))
}

fn sqlite_err(err: rusqlite::Error) -> SovereignError {
    SovereignError::Internal(format!("sqlite error: {err}"))
}

/// True when the caller may see digest-run bookkeeping for this scope.
fn scope_visible_to(caller: &Caller, scope: &str) -> bool {
    caller.is_admin()
        || caller.groups.iter().any(|g| g.trim() == scope)
        || caller.private_scope() == scope
}

/// Tokenize an FTS query to bare alphanumeric terms (at most 32); anything
/// else is a separator, so user input can never break the MATCH expression.
fn fts_tokens(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        if tokens.len() >= 32 {
            break;
        }
    }
    if !current.is_empty() && tokens.len() < 32 {
        tokens.push(current);
    }
    tokens
}

/// Normalize an Obsidian-style `[[wikilink]]` candidate (`[[scope/path|alias#sec]]`)
/// into `(raw_rel, raw_rel_with_md)`, rejecting empty targets or traversal segments.
fn normalize_wikilink_candidate(raw_target: &str) -> Option<(String, String)> {
    let without_alias = raw_target.split('|').next().unwrap_or("");
    let without_anchor = without_alias.split('#').next().unwrap_or("");
    let normalized = without_anchor.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_matches('/');
    if trimmed.is_empty()
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    let cand = trimmed.to_owned();
    let cand_md = if cand.ends_with(".md") {
        cand.clone()
    } else {
        format!("{cand}.md")
    };
    Some((cand, cand_md))
}

/// Resolve normalized wikilink candidate against caller-visible note paths:
/// 1) exact path match, 2) same source scope match (exact scoped path, else unique in-scope suffix),
/// 3) unique vault-wide suffix match; returns `None` when missing or ambiguous.
fn resolve_in_visible_paths(
    visible_paths: &[String],
    source_scope: Option<&str>,
    cand: &str,
    cand_md: &str,
) -> Option<String> {
    if let Some(hit) = visible_paths
        .iter()
        .find(|p| p.as_str() == cand || p.as_str() == cand_md)
    {
        return Some(hit.clone());
    }
    let suffix = format!("/{cand_md}");
    if let Some(scope) = source_scope {
        let scoped = format!("{scope}/{cand_md}");
        if let Some(hit) = visible_paths.iter().find(|p| p.as_str() == scoped) {
            return Some(hit.clone());
        }
        let scope_prefix = format!("{scope}/");
        let in_scope: Vec<&String> = visible_paths
            .iter()
            .filter(|p| p.starts_with(&scope_prefix) && p.ends_with(&suffix))
            .collect();
        if in_scope.len() == 1 {
            return Some(in_scope[0].clone());
        }
    }
    let matches: Vec<&String> = visible_paths
        .iter()
        .filter(|p| p.as_str() == cand_md || p.ends_with(&suffix))
        .collect();
    if matches.len() == 1 {
        Some(matches[0].clone())
    } else {
        None
    }
}

/// Extract unique inline `[[...]]` tokens in order of first appearance.
fn extract_wikilinks(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else {
            break;
        };
        let inner = &after[..end];
        if !inner.contains('\n') && !inner.contains('\r') {
            let trimmed = inner.trim().to_owned();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        rest = &after[end + 2..];
    }
    out
}
