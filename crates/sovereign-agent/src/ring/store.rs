use crate::ring::types::{
    JournalKind, JournalOpRow, JournalRow, JournalStatus, OpKind, OpStatus, RingError, RingResult,
    VPath,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;

const MIGRATION_1_SQL: &str = r#"
CREATE TABLE ring_runs (
  run_id        TEXT PRIMARY KEY,
  user_id       TEXT NOT NULL,
  client        TEXT NOT NULL,
  prompt        TEXT NOT NULL,
  mode          TEXT NOT NULL,
  auto_approve  TEXT NOT NULL,
  status        TEXT NOT NULL,
  route_kind    TEXT,
  recipe_id     TEXT,
  parent_run_id TEXT,
  depth         INTEGER NOT NULL DEFAULT 0,
  plan_json     TEXT,
  state_json    TEXT,
  summary       TEXT,
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL,
  finished_at   TEXT
);
CREATE INDEX idx_ring_runs_user ON ring_runs(user_id, created_at DESC);

CREATE TABLE ring_events (
  run_id    TEXT NOT NULL REFERENCES ring_runs(run_id) ON DELETE CASCADE,
  seq       INTEGER NOT NULL,
  ts        TEXT NOT NULL,
  name      TEXT NOT NULL,
  data_json TEXT NOT NULL,
  PRIMARY KEY (run_id, seq)
);

CREATE TABLE ring_journal (
  journal_id TEXT PRIMARY KEY,
  run_id     TEXT NOT NULL,
  step_id    TEXT NOT NULL,
  user_id    TEXT NOT NULL,
  kind       TEXT NOT NULL,
  label      TEXT NOT NULL,
  status     TEXT NOT NULL,
  created_at TEXT NOT NULL,
  undone_at  TEXT
);
CREATE INDEX idx_ring_journal_user ON ring_journal(user_id, created_at DESC);

CREATE TABLE ring_journal_ops (
  journal_id TEXT NOT NULL REFERENCES ring_journal(journal_id) ON DELETE CASCADE,
  idx        INTEGER NOT NULL,
  op         TEXT NOT NULL,
  src        TEXT,
  dst        TEXT,
  src_vpath  TEXT,
  dst_vpath  TEXT,
  size_bytes INTEGER,
  sha256     TEXT,
  status     TEXT NOT NULL,
  error      TEXT,
  PRIMARY KEY (journal_id, idx)
);

CREATE TABLE ring_memory (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id       TEXT NOT NULL,
  kind          TEXT NOT NULL,
  key           TEXT NOT NULL,
  value         TEXT NOT NULL,
  source_run_id TEXT,
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL,
  UNIQUE (user_id, kind, key)
);

CREATE TABLE ring_contacts (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id    TEXT NOT NULL,
  name       TEXT NOT NULL,
  email      TEXT NOT NULL,
  role       TEXT NOT NULL DEFAULT '',
  aliases    TEXT NOT NULL DEFAULT '',
  source     TEXT NOT NULL,
  use_count  INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  UNIQUE (user_id, email)
);

CREATE TABLE ring_drafts (
  draft_id         TEXT PRIMARY KEY,
  run_id           TEXT NOT NULL,
  user_id          TEXT NOT NULL,
  to_json          TEXT NOT NULL,
  cc_json          TEXT NOT NULL,
  subject          TEXT NOT NULL,
  body             TEXT NOT NULL,
  attachments_json TEXT NOT NULL,
  in_reply_to      TEXT,
  status           TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  send_after       TEXT,
  sent_at          TEXT,
  message_id       TEXT
);
"#;

pub struct RingStore {
    conn: Mutex<Connection>,
}

impl RingStore {
    pub fn open(path: impl AsRef<Path>) -> RingResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| RingError::io(format!("failed creating db directory: {e}")))?;
            }
        }
        let mut conn = Connection::open(path).map_err(sql_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
        )
        .map_err(sql_err)?;

        let version: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(sql_err)?;
        if version < 1 {
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_1_SQL).map_err(sql_err)?;
            tx.execute_batch("PRAGMA user_version = 1;")
                .map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
        }

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn user_version(&self) -> RingResult<i64> {
        let conn = self.lock()?;
        conn.query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(sql_err)
    }

    pub fn table_names(&self) -> RingResult<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn insert_pending_journal(
        &self,
        journal: &JournalRow,
        ops: &[JournalOpRow],
    ) -> RingResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        tx.execute(
            "INSERT INTO ring_journal (journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                journal.journal_id,
                journal.run_id,
                journal.step_id,
                journal.user_id,
                journal.kind.as_str(),
                journal.label,
                journal.status.as_str(),
                journal.created_at,
                journal.undone_at,
            ],
        )
        .map_err(sql_err)?;

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO ring_journal_ops (journal_id, idx, op, src, dst, src_vpath, dst_vpath, size_bytes, sha256, status, error)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )
                .map_err(sql_err)?;
            for op in ops {
                stmt.execute(params![
                    op.journal_id,
                    op.idx as i64,
                    op.op.as_str(),
                    op.src,
                    op.dst,
                    op.src_vpath.as_ref().map(|v| v.as_str()),
                    op.dst_vpath.as_ref().map(|v| v.as_str()),
                    op.size_bytes.map(|s| s as i64),
                    op.sha256,
                    op.status.as_str(),
                    op.error,
                ])
                .map_err(sql_err)?;
            }
        }

        tx.commit().map_err(sql_err)
    }

    pub fn update_op_status(
        &self,
        journal_id: &str,
        idx: usize,
        status: OpStatus,
        size_bytes: Option<u64>,
        sha256: Option<&str>,
        error: Option<&str>,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_journal_ops
             SET status = ?1,
                 size_bytes = COALESCE(?2, size_bytes),
                 sha256 = COALESCE(?3, sha256),
                 error = ?4
             WHERE journal_id = ?5 AND idx = ?6",
            params![
                status.as_str(),
                size_bytes.map(|s| s as i64),
                sha256,
                error,
                journal_id,
                idx as i64,
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn finalize_journal_status(
        &self,
        journal_id: &str,
        status: JournalStatus,
        undone_at: Option<&str>,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_journal
             SET status = ?1, undone_at = COALESCE(?2, undone_at)
             WHERE journal_id = ?3",
            params![status.as_str(), undone_at, journal_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn load_journal(
        &self,
        journal_id: &str,
    ) -> RingResult<Option<(JournalRow, Vec<JournalOpRow>)>> {
        let conn = self.lock()?;
        let journal = conn
            .query_row(
                "SELECT journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at
                 FROM ring_journal WHERE journal_id = ?1",
                params![journal_id],
                row_to_journal,
            )
            .optional()
            .map_err(sql_err)?;

        let Some(journal) = journal else {
            return Ok(None);
        };
        let ops = load_ops_for_journal(&conn, &journal.journal_id)?;
        Ok(Some((journal, ops)))
    }

    pub fn list_pending_journals(&self) -> RingResult<Vec<(JournalRow, Vec<JournalOpRow>)>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at
                 FROM ring_journal WHERE status = 'pending' ORDER BY created_at ASC",
            )
            .map_err(sql_err)?;
        let journals = collect_journals(&mut stmt, [])?;
        let mut out = Vec::with_capacity(journals.len());
        for j in journals {
            let ops = load_ops_for_journal(&conn, &j.journal_id)?;
            out.push((j, ops));
        }
        Ok(out)
    }

    pub fn list_undoable_journals(&self, user_id: &str) -> RingResult<Vec<JournalRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at
                 FROM ring_journal
                 WHERE user_id = ?1 AND status IN ('applied', 'partial')
                 ORDER BY created_at DESC, rowid DESC",
            )
            .map_err(sql_err)?;
        collect_journals(&mut stmt, params![user_id])
    }

    pub fn newest_undoable_journal(&self, user_id: &str) -> RingResult<Option<JournalRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at
             FROM ring_journal
             WHERE user_id = ?1 AND kind = 'file_ops' AND status IN ('applied', 'partial')
             ORDER BY created_at DESC, rowid DESC
             LIMIT 1",
            params![user_id],
            row_to_journal,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_expired_candidates(&self, cutoff_rfc3339: &str) -> RingResult<Vec<JournalRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_id, run_id, step_id, user_id, kind, label, status, created_at, undone_at
                 FROM ring_journal
                 WHERE created_at < ?1 AND status != 'expired'",
            )
            .map_err(sql_err)?;
        collect_journals(&mut stmt, params![cutoff_rfc3339])
    }

    pub fn mark_journal_expired(&self, journal_id: &str) -> RingResult<()> {
        self.finalize_journal_status(journal_id, JournalStatus::Expired, None)
    }

    fn lock(&self) -> RingResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| RingError::internal("ring sqlite mutex poisoned"))
    }
}

fn collect_journals<P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
) -> RingResult<Vec<JournalRow>> {
    let rows = stmt.query_map(params, row_to_journal).map_err(sql_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(sql_err)?);
    }
    Ok(out)
}

fn load_ops_for_journal(conn: &Connection, journal_id: &str) -> RingResult<Vec<JournalOpRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT journal_id, idx, op, src, dst, src_vpath, dst_vpath, size_bytes, sha256, status, error
             FROM ring_journal_ops WHERE journal_id = ?1 ORDER BY idx ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![journal_id], row_to_op)
        .map_err(sql_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(sql_err)?);
    }
    Ok(out)
}

fn row_to_journal(row: &rusqlite::Row<'_>) -> rusqlite::Result<JournalRow> {
    let kind_str: String = row.get(4)?;
    let status_str: String = row.get(6)?;
    let kind = JournalKind::from_db(&kind_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = JournalStatus::from_db(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(JournalRow {
        journal_id: row.get(0)?,
        run_id: row.get(1)?,
        step_id: row.get(2)?,
        user_id: row.get(3)?,
        kind,
        label: row.get(5)?,
        status,
        created_at: row.get(7)?,
        undone_at: row.get(8)?,
    })
}

fn row_to_op(row: &rusqlite::Row<'_>) -> rusqlite::Result<JournalOpRow> {
    let idx_raw: i64 = row.get(1)?;
    let op_str: String = row.get(2)?;
    let src_vp_raw: Option<String> = row.get(5)?;
    let dst_vp_raw: Option<String> = row.get(6)?;
    let size_raw: Option<i64> = row.get(7)?;
    let status_str: String = row.get(9)?;

    let op = OpKind::from_db(&op_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = OpStatus::from_db(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;

    let src_vpath = match src_vp_raw {
        Some(s) => Some(VPath::parse_syntax(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    let dst_vpath = match dst_vp_raw {
        Some(s) => Some(VPath::parse_syntax(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };

    Ok(JournalOpRow {
        journal_id: row.get(0)?,
        idx: idx_raw.max(0) as usize,
        op,
        src: row.get(3)?,
        dst: row.get(4)?,
        src_vpath,
        dst_vpath,
        size_bytes: size_raw.map(|s| s.max(0) as u64),
        sha256: row.get(8)?,
        status,
        error: row.get(10)?,
    })
}

fn sql_err(err: rusqlite::Error) -> RingError {
    RingError::internal(format!("sqlite error: {err}"))
}
