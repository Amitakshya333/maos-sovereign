use crate::ring::types::{
    now_utc_rfc3339, AutoApprove, ContactRow, DraftRow, DraftStatus, EmailAttachmentMeta,
    JournalKind, JournalOpRow, JournalRow, JournalStatus, MemoryItem, OpKind, OpStatus, RingError,
    RingEvent, RingResult, RunMode, RunRow, RunStatus, VPath,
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
        let has_tainted = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(ring_memory)")
                .map_err(sql_err)?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(sql_err)?;
            let mut found = false;
            for n in names {
                if n.map_err(sql_err)? == "tainted" {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_tainted {
            conn.execute_batch(
                "ALTER TABLE ring_memory ADD COLUMN tainted INTEGER NOT NULL DEFAULT 0;",
            )
            .map_err(sql_err)?;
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
            "INSERT INTO ring_runs (run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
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
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn get_run(&self, run_id: &str) -> RingResult<Option<RunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at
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
                    "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at
                     FROM ring_runs WHERE user_id = ?1 AND status = ?2
                     ORDER BY created_at DESC, rowid DESC LIMIT ?3",
                )
                .map_err(sql_err)?;
            collect_runs(&mut stmt, params![user_id, st.as_str(), cap])
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at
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
            "SELECT run_id, user_id, client, prompt, mode, auto_approve, status, route_kind, recipe_id, parent_run_id, depth, plan_json, state_json, summary, created_at, updated_at, finished_at
             FROM ring_runs
             WHERE user_id = ?1 AND status IN ('running', 'waiting_approval')
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![user_id],
            row_to_run,
        )
        .optional()
        .map_err(sql_err)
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
    })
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
