use crate::ring::types::{
    generate_prefixed_id, now_utc_rfc3339, AutoApprove, ContactRow, DraftRow, DraftStatus,
    EmailAttachmentMeta, InsertTelemetryInput, JournalKind, JournalOpRow, JournalRow,
    JournalStatus, MemoryItem, OpKind, OpStatus, ProfileEntry, RingError, RingEvent, RingResult,
    RingThreadDetail, RingThreadSummary, RunMode, RunRow, RunStatus, TelemetryEntry, ThreadDocRow,
    UpsertThreadDocInput, VPath,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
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
  tainted       INTEGER NOT NULL DEFAULT 0,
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

const MIGRATION_2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ring_threads (
  thread_id         TEXT PRIMARY KEY,
  user_id           TEXT NOT NULL,
  title             TEXT NOT NULL,
  compacted_summary TEXT NOT NULL DEFAULT '',
  created_at        TEXT NOT NULL,
  updated_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_threads_user ON ring_threads(user_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS ring_telemetry (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  scope_id   TEXT NOT NULL,
  user_id    TEXT NOT NULL,
  source     TEXT NOT NULL,
  event_time TEXT NOT NULL,
  metric_key TEXT NOT NULL,
  metric_val TEXT NOT NULL,
  tags       TEXT NOT NULL DEFAULT '',
  summary    TEXT NOT NULL,
  raw_json   TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_telemetry_scope ON ring_telemetry(user_id, scope_id, event_time DESC, id DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS ring_telemetry_fts USING fts5(
  entry_id UNINDEXED,
  scope_id UNINDEXED,
  user_id  UNINDEXED,
  text,
  tokenize='unicode61'
);

CREATE TABLE IF NOT EXISTS ring_profile (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id       TEXT NOT NULL,
  category      TEXT NOT NULL,
  key           TEXT NOT NULL,
  value         TEXT NOT NULL,
  source_run_id TEXT NOT NULL DEFAULT '',
  confidence    REAL NOT NULL DEFAULT 0.5,
  tainted       INTEGER NOT NULL DEFAULT 0,
  updated_at    TEXT NOT NULL,
  UNIQUE (user_id, category, key)
);
CREATE INDEX IF NOT EXISTS idx_ring_profile_user ON ring_profile(user_id, tainted, updated_at DESC);
"#;

const MIGRATION_3_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ring_thread_docs (
  doc_handle     TEXT PRIMARY KEY,
  thread_id      TEXT NOT NULL,
  user_id        TEXT NOT NULL,
  vpath          TEXT NOT NULL,
  name           TEXT NOT NULL,
  kind           TEXT NOT NULL,
  role           TEXT NOT NULL,
  sha256         TEXT NOT NULL,
  extracted_text TEXT NOT NULL DEFAULT '',
  char_count     INTEGER NOT NULL DEFAULT 0,
  truncated      INTEGER NOT NULL DEFAULT 0,
  tainted        INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,
  UNIQUE (thread_id, vpath, sha256)
);
CREATE INDEX IF NOT EXISTS idx_ring_thread_docs_thread
  ON ring_thread_docs(thread_id, created_at DESC);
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

        // Idempotent column migration for existing ring.sqlite databases from v1.
        ensure_column_exists(
            &conn,
            "ring_memory",
            "tainted",
            "ALTER TABLE ring_memory ADD COLUMN tainted INTEGER NOT NULL DEFAULT 0;",
        )?;

        let cur_ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(sql_err)?;
        if cur_ver < 2 {
            ensure_column_exists(
                &conn,
                "ring_runs",
                "thread_id",
                "ALTER TABLE ring_runs ADD COLUMN thread_id TEXT;",
            )?;
            ensure_column_exists(
                &conn,
                "ring_runs",
                "turn_index",
                "ALTER TABLE ring_runs ADD COLUMN turn_index INTEGER NOT NULL DEFAULT 0;",
            )?;
            ensure_column_exists(
                &conn,
                "ring_runs",
                "thinking_summary",
                "ALTER TABLE ring_runs ADD COLUMN thinking_summary TEXT;",
            )?;
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_2_SQL).map_err(sql_err)?;
            tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_ring_runs_thread ON ring_runs(user_id, thread_id, turn_index ASC);
                 PRAGMA user_version = 2;",
            )
            .map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
        }

        {
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_3_SQL).map_err(sql_err)?;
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

    pub fn upsert_memory(
        &self,
        user_id: &str,
        kind: &str,
        key: &str,
        value: &str,
        source_run_id: Option<&str>,
    ) -> RingResult<i64> {
        self.upsert_memory_with_taint(user_id, kind, key, value, source_run_id, false)
    }

    pub fn upsert_memory_with_taint(
        &self,
        user_id: &str,
        kind: &str,
        key: &str,
        value: &str,
        source_run_id: Option<&str>,
        tainted: bool,
    ) -> RingResult<i64> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        let tainted_flag: i64 = if tainted { 1 } else { 0 };
        conn.execute(
            "INSERT INTO ring_memory (user_id, kind, key, value, source_run_id, tainted, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(user_id, kind, key) DO UPDATE SET
               value = excluded.value,
               source_run_id = COALESCE(excluded.source_run_id, ring_memory.source_run_id),
               tainted = excluded.tainted,
               updated_at = excluded.updated_at",
            params![user_id, kind, key, value, source_run_id, tainted_flag, now],
        )
        .map_err(sql_err)?;
        let id: i64 = conn
            .query_row(
                "SELECT id FROM ring_memory WHERE user_id = ?1 AND kind = ?2 AND key = ?3",
                params![user_id, kind, key],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        Ok(id)
    }

    pub fn list_memory_items(&self, user_id: &str) -> RingResult<Vec<MemoryItem>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, key, value, source_run_id, updated_at
                 FROM ring_memory
                 WHERE user_id = ?1
                 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id], |row| {
                Ok(MemoryItem {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    source_run_id: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_memory_item(&self, user_id: &str, id: i64) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM ring_memory WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn upsert_contact(
        &self,
        user_id: &str,
        name: &str,
        email: &str,
        role: &str,
        aliases: &str,
        source: &str,
    ) -> RingResult<i64> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        let email_norm = email.trim().to_ascii_lowercase();
        let aliases_norm = aliases.trim().to_ascii_lowercase();
        conn.execute(
            "INSERT INTO ring_contacts (user_id, name, email, role, aliases, source, use_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)
             ON CONFLICT(user_id, email) DO UPDATE SET
               name = excluded.name,
               role = excluded.role,
               aliases = CASE WHEN excluded.aliases != '' THEN excluded.aliases ELSE ring_contacts.aliases END",
            params![user_id, name.trim(), email_norm, role.trim(), aliases_norm, source, now],
        )
        .map_err(sql_err)?;
        let id: i64 = conn
            .query_row(
                "SELECT id FROM ring_contacts WHERE user_id = ?1 AND email = ?2",
                params![user_id, email_norm],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        Ok(id)
    }

    pub fn list_contacts(&self, user_id: &str) -> RingResult<Vec<ContactRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, email, role, aliases, source, use_count, created_at
                 FROM ring_contacts
                 WHERE user_id = ?1
                 ORDER BY use_count DESC, id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id], |row| {
                Ok(ContactRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    email: row.get(2)?,
                    role: row.get(3)?,
                    aliases: row.get(4)?,
                    source: row.get(5)?,
                    use_count: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_contact(&self, user_id: &str, id: i64) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM ring_contacts WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn bump_contact_use_count(&self, user_id: &str, email: &str) -> RingResult<()> {
        let conn = self.lock()?;
        let email_norm = email.trim().to_ascii_lowercase();
        conn.execute(
            "UPDATE ring_contacts SET use_count = use_count + 1 WHERE user_id = ?1 AND email = ?2",
            params![user_id, email_norm],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn insert_draft(&self, draft: &DraftRow) -> RingResult<()> {
        let conn = self.lock()?;
        let to_json = serde_json::to_string(&draft.to)
            .map_err(|e| RingError::internal(format!("failed serializing draft.to: {e}")))?;
        let cc_json = serde_json::to_string(&draft.cc)
            .map_err(|e| RingError::internal(format!("failed serializing draft.cc: {e}")))?;
        let att_json = serde_json::to_string(&draft.attachments).map_err(|e| {
            RingError::internal(format!("failed serializing draft.attachments: {e}"))
        })?;
        conn.execute(
            "INSERT INTO ring_drafts
             (draft_id, run_id, user_id, to_json, cc_json, subject, body, attachments_json, in_reply_to, status, created_at, send_after, sent_at, message_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                draft.draft_id,
                draft.run_id,
                draft.user_id,
                to_json,
                cc_json,
                draft.subject,
                draft.body,
                att_json,
                draft.in_reply_to,
                draft.status.as_str(),
                draft.created_at,
                draft.send_after,
                draft.sent_at,
                draft.message_id,
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn get_draft(&self, draft_id: &str) -> RingResult<Option<DraftRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT draft_id, run_id, user_id, to_json, cc_json, subject, body, attachments_json, in_reply_to, status, created_at, send_after, sent_at, message_id
             FROM ring_drafts WHERE draft_id = ?1",
            params![draft_id],
            row_to_draft,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn update_draft_content_and_status(
        &self,
        draft_id: &str,
        subject: &str,
        body: &str,
        status: DraftStatus,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_drafts SET subject = ?1, body = ?2, status = ?3 WHERE draft_id = ?4",
            params![subject, body, status.as_str(), draft_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn mark_draft_queued(&self, draft_id: &str, send_after: &str) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_drafts SET status = 'queued', send_after = ?1 WHERE draft_id = ?2",
            params![send_after, draft_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn transition_queued_draft_to_sending(&self, draft_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE ring_drafts SET status = 'sending' WHERE draft_id = ?1 AND status = 'queued'",
                params![draft_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn transition_queued_draft_to_cancelled(&self, draft_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE ring_drafts SET status = 'cancelled' WHERE draft_id = ?1 AND status = 'queued'",
                params![draft_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn mark_draft_sent(
        &self,
        draft_id: &str,
        sent_at: &str,
        message_id: &str,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_drafts SET status = 'sent', sent_at = ?1, message_id = ?2 WHERE draft_id = ?3",
            params![sent_at, message_id, draft_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn mark_draft_failed(&self, draft_id: &str) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_drafts SET status = 'failed' WHERE draft_id = ?1",
            params![draft_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn list_queued_drafts_for_run(&self, run_id: &str) -> RingResult<Vec<DraftRow>> {
        let conn = self.lock()?;
        select_queued_drafts(&conn, Some(run_id))
    }

    pub fn cancel_queued_drafts_for_run(&self, run_id: &str) -> RingResult<Vec<DraftRow>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let drafts = select_queued_drafts(&tx, Some(run_id))?;
        if !drafts.is_empty() {
            tx.execute(
                "UPDATE ring_drafts SET status = 'cancelled' WHERE run_id = ?1 AND status = 'queued'",
                params![run_id],
            )
            .map_err(sql_err)?;
            tx.execute(
                "UPDATE ring_journal SET status = 'expired' WHERE run_id = ?1 AND kind = 'email' AND status IN ('applied', 'partial')",
                params![run_id],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(drafts)
    }

    pub fn cancel_queued_drafts_on_startup(&self) -> RingResult<Vec<DraftRow>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let drafts = select_queued_drafts(&tx, None)?;
        if !drafts.is_empty() {
            tx.execute(
                "UPDATE ring_drafts SET status = 'cancelled' WHERE status = 'queued'",
                [],
            )
            .map_err(sql_err)?;
            tx.execute(
                "UPDATE ring_journal SET status = 'expired' WHERE kind = 'email' AND status IN ('applied', 'partial')",
                [],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(drafts)
    }

    /// Any draft left in `sending` across a daemon restart had an SMTP send in flight whose
    /// outcome is unknown; fail it rather than wrongly marking it `cancelled`.
    pub fn fail_sending_drafts_on_startup(&self) -> RingResult<Vec<DraftRow>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let mut stmt = tx
            .prepare(
                "SELECT draft_id, run_id, user_id, to_json, cc_json, subject, body, attachments_json,
                        in_reply_to, status, created_at, send_after, sent_at, message_id
                 FROM ring_drafts
                 WHERE status = 'sending'
                 ORDER BY created_at ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt.query_map([], row_to_draft).map_err(sql_err)?;
        let mut drafts = Vec::new();
        for r in rows {
            drafts.push(r.map_err(sql_err)?);
        }
        drop(stmt);
        if !drafts.is_empty() {
            tx.execute(
                "UPDATE ring_drafts SET status = 'failed' WHERE status = 'sending'",
                [],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(drafts)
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

    pub fn insert_run(&self, run: &RunRow) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_runs (run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                run.run_id,
                run.user_id,
                run.client,
                run.prompt,
                run.mode.as_str(),
                run.auto_approve.as_str(),
                run.status.as_str(),
                run.route_kind,
                run.recipe_id,
                run.parent_run_id,
                run.depth as i64,
                run.plan_json,
                run.state_json,
                run.summary,
                run.created_at,
                run.updated_at,
                run.finished_at,
                run.thread_id,
                run.turn_index,
                run.thinking_summary,
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn create_or_resolve_thread(
        &self,
        user_id: &str,
        thread_id: Option<&str>,
        prompt: &str,
    ) -> RingResult<(String, i64)> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let res = resolve_or_create_thread_tx(&tx, user_id, thread_id, prompt, &now_utc_rfc3339())?;
        tx.commit().map_err(sql_err)?;
        Ok(res)
    }

    /// Atomically resolve/create `thread_id`, enforce single active run per `(user_id, thread_id)`,
    /// assign sequential `turn_index`, and insert the run row.
    pub fn insert_run_in_thread_atomic(&self, run: &RunRow) -> RingResult<(String, i64)> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let (tid, turn_index) = resolve_or_create_thread_tx(
            &tx,
            &run.user_id,
            run.thread_id.as_deref(),
            &run.prompt,
            &run.created_at,
        )?;
        let active: Option<String> = tx
            .query_row(
                "SELECT run_id FROM ring_runs
                 WHERE user_id = ?1 AND thread_id = ?2 AND status IN ('running', 'waiting_approval')
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![&run.user_id, &tid],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if let Some(active_run_id) = active {
            return Err(RingError::new(
                "run_active",
                format!("active run '{active_run_id}' in thread '{tid}'"),
            ));
        }

        tx.execute(
            "INSERT INTO ring_runs (run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                run.run_id,
                run.user_id,
                run.client,
                run.prompt,
                run.mode.as_str(),
                run.auto_approve.as_str(),
                run.status.as_str(),
                run.route_kind,
                run.recipe_id,
                run.parent_run_id,
                run.depth as i64,
                run.plan_json,
                run.state_json,
                run.summary,
                run.created_at,
                run.updated_at,
                run.finished_at,
                &tid,
                turn_index,
                run.thinking_summary,
            ],
        )
        .map_err(sql_err)?;
        tx.execute(
            "UPDATE ring_threads SET updated_at = ?1 WHERE thread_id = ?2",
            params![&run.updated_at, &tid],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok((tid, turn_index))
    }

    pub fn get_run(&self, run_id: &str) -> RingResult<Option<RunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
             FROM ring_runs WHERE run_id = ?1",
            params![run_id],
            row_to_run,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_runs(
        &self,
        user_id: &str,
        status: Option<RunStatus>,
        limit: usize,
    ) -> RingResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let cap = limit.clamp(1, 100) as i64;
        if let Some(st) = status {
            let mut stmt = conn
                .prepare(
                    "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
                     FROM ring_runs WHERE user_id = ?1 AND status = ?2
                     ORDER BY created_at DESC, rowid DESC LIMIT ?3",
                )
                .map_err(sql_err)?;
            collect_runs(&mut stmt, params![user_id, st.as_str(), cap])
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
                     FROM ring_runs WHERE user_id = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT ?2",
                )
                .map_err(sql_err)?;
            collect_runs(&mut stmt, params![user_id, cap])
        }
    }

    pub fn find_active_run_for_user(&self, user_id: &str) -> RingResult<Option<RunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
             FROM ring_runs
             WHERE user_id = ?1 AND status IN ('running', 'waiting_approval')
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![user_id],
            row_to_run,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn find_active_run_in_thread(
        &self,
        user_id: &str,
        thread_id: &str,
    ) -> RingResult<Option<RunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
             FROM ring_runs
             WHERE user_id = ?1 AND thread_id = ?2 AND status IN ('running', 'waiting_approval')
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![user_id, thread_id],
            row_to_run,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_threads(&self, user_id: &str, limit: usize) -> RingResult<Vec<RingThreadSummary>> {
        let conn = self.lock()?;
        let cap = limit.clamp(1, 100) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT t.thread_id, t.user_id, t.title, t.compacted_summary, t.created_at, t.updated_at,
                        (SELECT r.run_id FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status IN ('running', 'waiting_approval') ORDER BY r.turn_index DESC, r.rowid DESC LIMIT 1) AS active_run_id,
                        EXISTS(SELECT 1 FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status = 'waiting_approval') AS waiting_approval,
                        (SELECT COUNT(*) FROM ring_runs r WHERE r.thread_id = t.thread_id) AS run_count
                 FROM ring_threads t
                 WHERE t.user_id = ?1
                 ORDER BY t.updated_at DESC, t.rowid DESC
                 LIMIT ?2",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, cap], row_to_thread_summary)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn get_thread_detail(
        &self,
        user_id: &str,
        thread_id: &str,
    ) -> RingResult<Option<RingThreadDetail>> {
        let conn = self.lock()?;
        let thread = conn
            .query_row(
                "SELECT t.thread_id, t.user_id, t.title, t.compacted_summary, t.created_at, t.updated_at,
                        (SELECT r.run_id FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status IN ('running', 'waiting_approval') ORDER BY r.turn_index DESC, r.rowid DESC LIMIT 1) AS active_run_id,
                        EXISTS(SELECT 1 FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status = 'waiting_approval') AS waiting_approval,
                        (SELECT COUNT(*) FROM ring_runs r WHERE r.thread_id = t.thread_id) AS run_count
                 FROM ring_threads t
                 WHERE t.thread_id = ?1",
                params![thread_id],
                row_to_thread_summary,
            )
            .optional()
            .map_err(sql_err)?;
        let Some(thread) = thread else {
            return Ok(None);
        };
        if thread.user_id != user_id {
            return Err(RingError::policy_denied("thread belongs to another user"));
        }
        let mut stmt = conn
            .prepare(
                "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at, thread_id, turn_index, thinking_summary
                 FROM ring_runs WHERE thread_id = ?1
                 ORDER BY turn_index ASC, rowid ASC",
            )
            .map_err(sql_err)?;
        let runs = collect_runs(&mut stmt, params![thread_id])?;
        Ok(Some(RingThreadDetail { thread, runs }))
    }

    pub fn update_thread_compaction(
        &self,
        thread_id: &str,
        compacted_summary: &str,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        conn.execute(
            "UPDATE ring_threads SET compacted_summary = ?1, updated_at = ?2 WHERE thread_id = ?3",
            params![compacted_summary, now, thread_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn update_run_thinking_summary(
        &self,
        run_id: &str,
        thinking_summary: &str,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        conn.execute(
            "UPDATE ring_runs SET thinking_summary = ?1, updated_at = ?2 WHERE run_id = ?3",
            params![thinking_summary, now, run_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn insert_telemetry(
        &self,
        user_id: &str,
        input: &InsertTelemetryInput,
    ) -> RingResult<TelemetryEntry> {
        let scope_id = input.scope_id.trim();
        let source = input.source.trim();
        let metric_key = input.metric_key.trim();
        let metric_val = input.metric_val.trim();
        let summary = input.summary.trim();
        if scope_id.is_empty() || source.is_empty() || metric_key.is_empty() || summary.is_empty() {
            return Err(RingError::invalid_input(
                "telemetry scope_id, source, metric_key, and summary must be non-empty",
            ));
        }
        let now = now_utc_rfc3339();
        let event_time = input
            .event_time
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&now)
            .to_owned();
        let tags = input.tags.trim().to_owned();
        let raw_json = if input.raw_json.trim().is_empty() {
            "{}".to_owned()
        } else {
            input.raw_json.trim().to_owned()
        };

        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        tx.execute(
            "INSERT INTO ring_telemetry (scope_id, user_id, source, event_time, metric_key, metric_val, tags, summary, raw_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                scope_id,
                user_id,
                source,
                &event_time,
                metric_key,
                metric_val,
                &tags,
                summary,
                &raw_json,
                &now,
            ],
        )
        .map_err(sql_err)?;
        let id = tx.last_insert_rowid();
        let fts_text = format!("{source} {metric_key} {metric_val} {tags} {summary}");
        tx.execute(
            "INSERT INTO ring_telemetry_fts (entry_id, scope_id, user_id, text) VALUES (?1, ?2, ?3, ?4)",
            params![id, scope_id, user_id, fts_text],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(TelemetryEntry {
            id,
            scope_id: scope_id.to_owned(),
            user_id: user_id.to_owned(),
            source: source.to_owned(),
            event_time,
            metric_key: metric_key.to_owned(),
            metric_val: metric_val.to_owned(),
            tags,
            summary: summary.to_owned(),
            raw_json,
            created_at: now,
        })
    }

    pub fn query_telemetry(
        &self,
        user_id: &str,
        scope_id: Option<&str>,
        query: Option<&str>,
        metric_key: Option<&str>,
        limit: usize,
    ) -> RingResult<Vec<TelemetryEntry>> {
        let cap = limit.clamp(1, 200) as i64;
        let norm_scope = scope_id.map(str::trim).filter(|s| !s.is_empty());
        let norm_metric = metric_key.map(str::trim).filter(|s| !s.is_empty());
        let fts_query = query.and_then(build_safe_fts_query);
        let conn = self.lock()?;

        if let Some(ref fts) = fts_query {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id, t.scope_id, t.user_id, t.source, t.event_time, t.metric_key, t.metric_val, t.tags, t.summary, t.raw_json, t.created_at
                     FROM ring_telemetry_fts f
                     JOIN ring_telemetry t ON t.id = f.entry_id
                     WHERE ring_telemetry_fts MATCH ?1
                       AND t.user_id = ?2
                       AND (?3 IS NULL OR t.scope_id = ?3)
                       AND (?4 IS NULL OR t.metric_key = ?4)
                     ORDER BY bm25(ring_telemetry_fts) ASC, t.event_time DESC, t.id DESC
                     LIMIT ?5",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(
                    params![fts, user_id, norm_scope, norm_metric, cap],
                    row_to_telemetry,
                )
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(sql_err)?);
            }
            return Ok(out);
        }

        let mut stmt = conn
            .prepare(
                "SELECT id, scope_id, user_id, source, event_time, metric_key, metric_val, tags, summary, raw_json, created_at
                 FROM ring_telemetry
                 WHERE user_id = ?1
                   AND (?2 IS NULL OR scope_id = ?2)
                   AND (?3 IS NULL OR metric_key = ?3)
                 ORDER BY event_time DESC, id DESC
                 LIMIT ?4",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![user_id, norm_scope, norm_metric, cap],
                row_to_telemetry,
            )
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_profile(
        &self,
        user_id: &str,
        category: &str,
        key: &str,
        value: &str,
        source_run_id: &str,
        confidence: f64,
        tainted: bool,
    ) -> RingResult<ProfileEntry> {
        let category = category.trim();
        if !matches!(category, "style" | "preference" | "workflow" | "reaction") {
            return Err(RingError::invalid_input(format!(
                "invalid profile category '{category}'"
            )));
        }
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(RingError::invalid_input(
                "profile key and value must be non-empty",
            ));
        }
        let conf = if confidence.is_finite() {
            confidence.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let now = now_utc_rfc3339();
        let tainted_i: i64 = i64::from(tainted);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_profile (user_id, category, key, value, source_run_id, confidence, tainted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(user_id, category, key) DO UPDATE SET
               value = excluded.value,
               source_run_id = excluded.source_run_id,
               confidence = excluded.confidence,
               tainted = excluded.tainted,
               updated_at = excluded.updated_at",
            params![user_id, category, key, value, source_run_id, conf, tainted_i, now],
        )
        .map_err(sql_err)?;
        conn.query_row(
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE user_id = ?1 AND category = ?2 AND key = ?3",
            params![user_id, category, key],
            row_to_profile,
        )
        .map_err(sql_err)
    }

    pub fn list_profile(
        &self,
        user_id: &str,
        include_tainted: bool,
    ) -> RingResult<Vec<ProfileEntry>> {
        let conn = self.lock()?;
        let sql = if include_tainted {
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE user_id = ?1
             ORDER BY confidence DESC, updated_at DESC, id DESC"
        } else {
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE user_id = ?1 AND tainted = 0
             ORDER BY confidence DESC, updated_at DESC, id DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id], row_to_profile)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_profile(&self, user_id: &str, id: i64) -> RingResult<bool> {
        let conn = self.lock()?;
        let affected = conn
            .execute(
                "DELETE FROM ring_profile WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )
            .map_err(sql_err)?;
        Ok(affected > 0)
    }

    pub fn update_run_route(
        &self,
        run_id: &str,
        route_kind: &str,
        recipe_id: Option<&str>,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        conn.execute(
            "UPDATE ring_runs SET route_kind = ?1, recipe_id = ?2, updated_at = ?3 WHERE run_id = ?4",
            params![route_kind, recipe_id, now, run_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn update_run_status(
        &self,
        run_id: &str,
        status: RunStatus,
        summary: Option<&str>,
        finished_at: Option<&str>,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        conn.execute(
            "UPDATE ring_runs
             SET status = ?1,
                 summary = COALESCE(?2, summary),
                 finished_at = COALESCE(?3, finished_at),
                 updated_at = ?4
             WHERE run_id = ?5",
            params![status.as_str(), summary, finished_at, now, run_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn update_run_plan_and_state(
        &self,
        run_id: &str,
        status: RunStatus,
        plan_json: Option<&str>,
        state_json: &str,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        let now = now_utc_rfc3339();
        conn.execute(
            "UPDATE ring_runs
             SET status = ?1,
                 plan_json = COALESCE(?2, plan_json),
                 state_json = ?3,
                 updated_at = ?4
             WHERE run_id = ?5",
            params![status.as_str(), plan_json, state_json, now, run_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn upsert_thread_doc(&self, input: &UpsertThreadDocInput<'_>) -> RingResult<ThreadDocRow> {
        const THREAD_DOC_MAX_CHARS: usize = 200_000;
        let full_char_count = input.extracted_text.chars().count();
        let (stored_text, truncated) = if full_char_count > THREAD_DOC_MAX_CHARS {
            (
                input
                    .extracted_text
                    .chars()
                    .take(THREAD_DOC_MAX_CHARS)
                    .collect::<String>(),
                true,
            )
        } else {
            (input.extracted_text.to_owned(), false)
        };
        let doc_handle = generate_prefixed_id("td_", 12);
        let now = now_utc_rfc3339();
        let tainted_i: i64 = i64::from(input.tainted);
        let truncated_i: i64 = i64::from(truncated);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_thread_docs (doc_handle, thread_id, user_id, vpath, name, kind, role, sha256, extracted_text, char_count, truncated, tainted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(thread_id, vpath, sha256) DO UPDATE SET
               extracted_text = excluded.extracted_text,
               char_count = excluded.char_count,
               truncated = excluded.truncated,
               tainted = excluded.tainted",
            params![
                &doc_handle,
                input.thread_id,
                input.user_id,
                input.vpath,
                input.name,
                input.kind,
                input.role,
                input.sha256,
                &stored_text,
                full_char_count as i64,
                truncated_i,
                tainted_i,
                &now,
            ],
        )
        .map_err(sql_err)?;
        conn.query_row(
            "SELECT doc_handle, thread_id, user_id, vpath, name, kind, role, sha256, extracted_text, char_count, truncated, tainted, created_at
             FROM ring_thread_docs WHERE thread_id = ?1 AND vpath = ?2 AND sha256 = ?3",
            params![input.thread_id, input.vpath, input.sha256],
            |row| {
                Ok(ThreadDocRow {
                    doc_handle: row.get(0)?,
                    thread_id: row.get(1)?,
                    user_id: row.get(2)?,
                    vpath: row.get(3)?,
                    name: row.get(4)?,
                    kind: row.get(5)?,
                    role: row.get(6)?,
                    sha256: row.get(7)?,
                    extracted_text: row.get(8)?,
                    char_count: row.get(9)?,
                    truncated: row.get::<_, i64>(10)? != 0,
                    tainted: row.get::<_, i64>(11)? != 0,
                    created_at: row.get(12)?,
                })
            },
        )
        .map_err(sql_err)
    }

    pub fn list_thread_docs(
        &self,
        user_id: &str,
        thread_id: &str,
    ) -> RingResult<Vec<ThreadDocRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT doc_handle, thread_id, user_id, vpath, name, kind, role, sha256, extracted_text, char_count, truncated, tainted, created_at
                 FROM ring_thread_docs
                 WHERE user_id = ?1 AND thread_id = ?2
                 ORDER BY created_at DESC, rowid DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, thread_id], |row| {
                Ok(ThreadDocRow {
                    doc_handle: row.get(0)?,
                    thread_id: row.get(1)?,
                    user_id: row.get(2)?,
                    vpath: row.get(3)?,
                    name: row.get(4)?,
                    kind: row.get(5)?,
                    role: row.get(6)?,
                    sha256: row.get(7)?,
                    extracted_text: row.get(8)?,
                    char_count: row.get(9)?,
                    truncated: row.get::<_, i64>(10)? != 0,
                    tainted: row.get::<_, i64>(11)? != 0,
                    created_at: row.get(12)?,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn append_event(
        &self,
        run_id: &str,
        name: &str,
        data: &serde_json::Value,
    ) -> RingResult<RingEvent> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let ts = now_utc_rfc3339();
        let next_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM ring_events WHERE run_id = ?1",
                params![run_id],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        let data_json = serde_json::to_string(data)
            .map_err(|e| RingError::internal(format!("failed serializing event: {e}")))?;
        tx.execute(
            "INSERT INTO ring_events (run_id, seq, ts, name, data_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run_id, next_seq, ts, name, data_json],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(RingEvent {
            seq: next_seq,
            ts,
            run_id: run_id.to_owned(),
            event: name.to_owned(),
            data: data.clone(),
        })
    }

    /// Atomically persist run state + plan + `checkpoint` event in one transaction (CONTRACTS C9).
    pub fn commit_checkpoint(
        &self,
        run_id: &str,
        status: RunStatus,
        plan_json: &str,
        state_json: &str,
        step_id: &str,
    ) -> RingResult<RingEvent> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let ts = now_utc_rfc3339();

        tx.execute(
            "UPDATE ring_runs
             SET status = ?1, plan_json = ?2, state_json = ?3, updated_at = ?4
             WHERE run_id = ?5",
            params![status.as_str(), plan_json, state_json, ts, run_id],
        )
        .map_err(sql_err)?;

        let next_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM ring_events WHERE run_id = ?1",
                params![run_id],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        let data = serde_json::json!({
            "run_id": run_id,
            "step_id": step_id,
            "seq": next_seq,
        });
        let data_json = serde_json::to_string(&data)
            .map_err(|e| RingError::internal(format!("failed serializing checkpoint: {e}")))?;
        tx.execute(
            "INSERT INTO ring_events (run_id, seq, ts, name, data_json) VALUES (?1, ?2, ?3, 'checkpoint', ?4)",
            params![run_id, next_seq, ts, data_json],
        )
        .map_err(sql_err)?;

        tx.commit().map_err(sql_err)?;
        Ok(RingEvent {
            seq: next_seq,
            ts,
            run_id: run_id.to_owned(),
            event: "checkpoint".to_owned(),
            data,
        })
    }

    pub fn list_events_after(&self, run_id: &str, after_seq: i64) -> RingResult<Vec<RingEvent>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT seq, ts, run_id, name, data_json
                 FROM ring_events
                 WHERE run_id = ?1 AND seq > ?2
                 ORDER BY seq ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![run_id, after_seq], |row| {
                let seq: i64 = row.get(0)?;
                let ts: String = row.get(1)?;
                let run_id: String = row.get(2)?;
                let event: String = row.get(3)?;
                let data_json: String = row.get(4)?;
                let data: serde_json::Value = serde_json::from_str(&data_json).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        4,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
                Ok(RingEvent {
                    seq,
                    ts,
                    run_id,
                    event,
                    data,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn mark_interrupted_on_startup(&self) -> RingResult<Vec<String>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let mut stmt = tx
            .prepare("SELECT run_id FROM ring_runs WHERE status IN ('running', 'waiting_approval')")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql_err)?;
        let mut ids = Vec::new();
        for r in rows {
            ids.push(r.map_err(sql_err)?);
        }
        drop(stmt);
        if !ids.is_empty() {
            let now = now_utc_rfc3339();
            tx.execute(
                "UPDATE ring_runs SET status = 'interrupted', updated_at = ?1
                 WHERE status IN ('running', 'waiting_approval')",
                params![now],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(ids)
    }

    pub fn list_memory_rows(
        &self,
        user_id: &str,
        limit: usize,
    ) -> RingResult<Vec<(String, String, String)>> {
        Ok(self
            .list_memory_rows_with_taint(user_id, limit)?
            .into_iter()
            .filter(|(_, _, _, tainted)| !*tainted)
            .map(|(k, key, v, _)| (k, key, v))
            .collect())
    }

    pub fn list_memory_rows_with_taint(
        &self,
        user_id: &str,
        limit: usize,
    ) -> RingResult<Vec<(String, String, String, bool)>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT kind, key, value, tainted FROM ring_memory
                 WHERE user_id = ?1
                 ORDER BY updated_at DESC, id DESC
                 LIMIT ?2",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, limit as i64], |row| {
                let tainted_i: i64 = row.get(3)?;
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, tainted_i != 0))
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn list_undoable_journals_for_run(&self, run_id: &str) -> RingResult<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_id FROM ring_journal
                 WHERE run_id = ?1 AND status IN ('applied', 'partial')
                 ORDER BY created_at DESC, rowid DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![run_id], |row| row.get::<_, String>(0))
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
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

fn select_queued_drafts(
    conn: &rusqlite::Connection,
    run_id: Option<&str>,
) -> RingResult<Vec<DraftRow>> {
    let mut drafts = Vec::new();
    match run_id {
        Some(rid) => {
            let mut stmt = conn
                .prepare(
                    "SELECT draft_id, run_id, user_id, to_json, cc_json, subject, body, attachments_json, in_reply_to, status, created_at, send_after, sent_at, message_id
                     FROM ring_drafts WHERE run_id = ?1 AND status = 'queued'",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![rid], row_to_draft)
                .map_err(sql_err)?;
            for r in rows {
                drafts.push(r.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare(
                    "SELECT draft_id, run_id, user_id, to_json, cc_json, subject, body, attachments_json, in_reply_to, status, created_at, send_after, sent_at, message_id
                     FROM ring_drafts WHERE status = 'queued'",
                )
                .map_err(sql_err)?;
            let rows = stmt.query_map([], row_to_draft).map_err(sql_err)?;
            for r in rows {
                drafts.push(r.map_err(sql_err)?);
            }
        }
    }
    Ok(drafts)
}

fn collect_runs<P: rusqlite::Params>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
) -> RingResult<Vec<RunRow>> {
    let rows = stmt.query_map(params, row_to_run).map_err(sql_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(sql_err)?);
    }
    Ok(out)
}

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    let mode_str: String = row.get(4)?;
    let auto_str: String = row.get(5)?;
    let status_str: String = row.get(6)?;
    let depth_raw: i64 = row.get(10)?;

    let mode = RunMode::from_db(&mode_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let auto_approve = AutoApprove::from_db(&auto_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = RunStatus::from_db(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(RunRow {
        run_id: row.get(0)?,
        user_id: row.get(1)?,
        client: row.get(2)?,
        prompt: row.get(3)?,
        mode,
        auto_approve,
        status,
        route_kind: row.get(7)?,
        recipe_id: row.get(8)?,
        parent_run_id: row.get(9)?,
        depth: depth_raw.max(0) as u32,
        plan_json: row.get(11)?,
        state_json: row.get(12)?,
        summary: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
        finished_at: row.get(16)?,
        thread_id: row.get(17)?,
        turn_index: row.get(18)?,
        thinking_summary: row.get(19)?,
    })
}

fn ensure_column_exists(
    conn: &Connection,
    table: &str,
    col: &str,
    alter_sql: &str,
) -> RingResult<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma).map_err(sql_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(sql_err)?;
    let mut found = false;
    for r in rows {
        if r.map_err(sql_err)? == col {
            found = true;
            break;
        }
    }
    drop(stmt);
    if !found {
        conn.execute_batch(alter_sql).map_err(sql_err)?;
    }
    Ok(())
}

fn resolve_or_create_thread_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
    thread_id: Option<&str>,
    prompt: &str,
    now: &str,
) -> RingResult<(String, i64)> {
    if let Some(tid) = thread_id.map(str::trim).filter(|s| !s.is_empty()) {
        let owner: Option<String> = tx
            .query_row(
                "SELECT user_id FROM ring_threads WHERE thread_id = ?1",
                params![tid],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match owner {
            Some(ref u) if u != user_id => {
                return Err(RingError::policy_denied("thread belongs to another user"));
            }
            Some(_) => {
                let next_turn: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(turn_index), -1) + 1 FROM ring_runs WHERE thread_id = ?1",
                        params![tid],
                        |row| row.get(0),
                    )
                    .map_err(sql_err)?;
                return Ok((tid.to_owned(), next_turn));
            }
            None => {
                return Err(RingError::not_found(
                    "thread_not_found",
                    format!("thread '{tid}' not found"),
                ));
            }
        }
    }

    let tid = generate_prefixed_id("th_", 12);
    let title: String = prompt.trim().chars().take(72).collect();
    let title = if title.is_empty() {
        "New Thread".to_owned()
    } else {
        title
    };
    tx.execute(
        "INSERT INTO ring_threads (thread_id, user_id, title, compacted_summary, created_at, updated_at)
         VALUES (?1, ?2, ?3, '', ?4, ?4)",
        params![&tid, user_id, title, now],
    )
    .map_err(sql_err)?;
    Ok((tid, 0))
}

fn row_to_thread_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<RingThreadSummary> {
    let waiting_i: i64 = row.get(7)?;
    let count_i: i64 = row.get(8)?;
    Ok(RingThreadSummary {
        thread_id: row.get(0)?,
        user_id: row.get(1)?,
        title: row.get(2)?,
        compacted_summary: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        active_run_id: row.get(6)?,
        waiting_approval: waiting_i != 0,
        run_count: count_i.max(0) as usize,
    })
}

fn row_to_telemetry(row: &rusqlite::Row<'_>) -> rusqlite::Result<TelemetryEntry> {
    Ok(TelemetryEntry {
        id: row.get(0)?,
        scope_id: row.get(1)?,
        user_id: row.get(2)?,
        source: row.get(3)?,
        event_time: row.get(4)?,
        metric_key: row.get(5)?,
        metric_val: row.get(6)?,
        tags: row.get(7)?,
        summary: row.get(8)?,
        raw_json: row.get(9)?,
        created_at: row.get(10)?,
    })
}

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProfileEntry> {
    let tainted_i: i64 = row.get(6)?;
    Ok(ProfileEntry {
        id: row.get(0)?,
        category: row.get(1)?,
        key: row.get(2)?,
        value: row.get(3)?,
        source_run_id: row.get(4)?,
        confidence: row.get(5)?,
        tainted: tainted_i != 0,
        updated_at: row.get(7)?,
    })
}

fn build_safe_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '/')
        .map(str::trim)
        .filter(|t| t.len() >= 2)
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .take(8)
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" OR "))
    }
}

fn row_to_draft(row: &rusqlite::Row<'_>) -> rusqlite::Result<DraftRow> {
    let to_json: String = row.get(3)?;
    let cc_json: String = row.get(4)?;
    let att_json: String = row.get(7)?;
    let status_str: String = row.get(9)?;

    let to: Vec<String> = serde_json::from_str(&to_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let cc: Vec<String> = serde_json::from_str(&cc_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let attachments: Vec<EmailAttachmentMeta> = serde_json::from_str(&att_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = DraftStatus::from_db(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(DraftRow {
        draft_id: row.get(0)?,
        run_id: row.get(1)?,
        user_id: row.get(2)?,
        to,
        cc,
        subject: row.get(5)?,
        body: row.get(6)?,
        attachments,
        in_reply_to: row.get(8)?,
        status,
        created_at: row.get(10)?,
        send_after: row.get(11)?,
        sent_at: row.get(12)?,
        message_id: row.get(13)?,
    })
}

fn sql_err(err: rusqlite::Error) -> RingError {
    RingError::internal(format!("sqlite error: {err}"))
}
