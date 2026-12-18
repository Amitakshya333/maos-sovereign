use crate::ring::types::{
    generate_prefixed_id, now_utc_rfc3339, AutoApprove, ContactRow, CoworkerMemoryGroups,
    CreateMemoryV2Input, CreateRoutineInput, DraftRow, DraftStatus, EmailAttachmentMeta,
    GroupedMemoryResponse, InsertTelemetryInput, JournalKind, JournalOpRow, JournalRow,
    JournalStatus, MemoryItem, MemoryJournalEntry, MemoryStats, MemoryTidyReport,
    MemoryV2WriteResult, OpKind, OpStatus, PatchRoutineInput, ProfileEntry, RingCardRow, RingError,
    RingEvent, RingInboxRow, RingResult, RingThreadDetail, RingThreadSummary, RoutineMissedPolicy,
    RoutineOverlapPolicy, RoutineRow, RoutineRunLocation, RoutineRunRow, RunMode, RunRow,
    RunStatus, TelemetryEntry, ThreadDocRow, UpsertThreadDocInput, VPath, ABOUT_ME_CAP_CHARS,
    DEFAULT_MEMORY_CAP_CHARS, ROUTINE_CARD_TTL_HOURS,
};
use crate::ring::mail::{
    parse_strict_email_address, sanitize_or_validate_inbound_headers, MailCaller, MailFuture,
    MailMessage, MailReader, MailSearchItem, MailSearchQuery, MailTransport, OutgoingMail,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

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

const MIGRATION_CW05_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ring_memory_journal (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  journal_id     TEXT NOT NULL UNIQUE,
  user_id        TEXT NOT NULL,
  bot_id         TEXT,
  op             TEXT NOT NULL,
  target_kind    TEXT NOT NULL,
  item_key       TEXT NOT NULL,
  before_json    TEXT,
  after_json     TEXT,
  source_run_id  TEXT,
  tainted        INTEGER NOT NULL DEFAULT 0,
  undone         INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,
  undone_at      TEXT
);
CREATE INDEX IF NOT EXISTS idx_ring_mem_journal_user
  ON ring_memory_journal(user_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS ring_cards (
  card_id         TEXT PRIMARY KEY,
  thread_id       TEXT,
  run_id          TEXT,
  user_id         TEXT NOT NULL,
  kind            TEXT NOT NULL,
  status          TEXT NOT NULL,
  approval_id     TEXT,
  expires_at      TEXT,
  payload_json    TEXT NOT NULL,
  resolution_json TEXT,
  created_at      TEXT NOT NULL,
  resolved_at     TEXT
);
CREATE INDEX IF NOT EXISTS idx_ring_cards_user
  ON ring_cards(user_id, status, expires_at);

CREATE TABLE IF NOT EXISTS ring_inbox (
  item_id      TEXT PRIMARY KEY,
  user_id      TEXT NOT NULL,
  tab          TEXT NOT NULL,
  source       TEXT NOT NULL,
  thread_id    TEXT,
  run_id       TEXT,
  routine_id   TEXT,
  card_id      TEXT REFERENCES ring_cards(card_id) ON DELETE SET NULL,
  title        TEXT NOT NULL,
  summary      TEXT NOT NULL,
  ref_json     TEXT NOT NULL DEFAULT '{}',
  read_at      TEXT,
  resolved_at  TEXT,
  created_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_inbox_tab
  ON ring_inbox(user_id, tab, created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS ring_memory_fts USING fts5(
  mem_id UNINDEXED,
  user_id UNINDEXED,
  bot_id UNINDEXED,
  text,
  tokenize='unicode61'
);
"#;

const MIGRATION_CW08_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ring_routines (
  id                   TEXT PRIMARY KEY,
  user_id              TEXT NOT NULL,
  bot_id               TEXT NOT NULL,
  title_sentence       TEXT NOT NULL,
  trigger_kind         TEXT NOT NULL,
  schedule             TEXT NOT NULL,
  recipe_id            TEXT NOT NULL,
  slots_json           TEXT NOT NULL DEFAULT '{}',
  mode                 TEXT NOT NULL,
  watch_query_json     TEXT NOT NULL DEFAULT '{}',
  last_hash            TEXT,
  quiet_hours          TEXT NOT NULL DEFAULT '',
  missed_policy        TEXT NOT NULL DEFAULT 'skip',
  overlap_policy       TEXT NOT NULL DEFAULT 'skip',
  run_location         TEXT NOT NULL DEFAULT 'thread',
  until_at             TEXT,
  enabled              INTEGER NOT NULL DEFAULT 1,
  fail_count           INTEGER NOT NULL DEFAULT 0,
  running_since        TEXT,
  last_run_at          TEXT,
  last_status          TEXT,
  next_run_at          TEXT,
  created_from_run_id  TEXT,
  thread_id            TEXT,
  queued_trigger       INTEGER NOT NULL DEFAULT 0,
  created_at           TEXT NOT NULL,
  updated_at           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_routines_due
  ON ring_routines(enabled, next_run_at);

CREATE TABLE IF NOT EXISTS ring_routine_runs (
  id             TEXT PRIMARY KEY,
  routine_id     TEXT NOT NULL REFERENCES ring_routines(id) ON DELETE CASCADE,
  run_id         TEXT,
  triggered_at   TEXT NOT NULL,
  finished_at    TEXT,
  gate_outcome   TEXT NOT NULL,
  notify_outcome TEXT NOT NULL,
  status         TEXT NOT NULL,
  result_hash    TEXT,
  summary        TEXT NOT NULL DEFAULT '',
  error          TEXT
);
CREATE INDEX IF NOT EXISTS idx_ring_routine_runs_rtn
  ON ring_routine_runs(routine_id, triggered_at DESC);
"#;

const MIGRATION_MAIL_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ring_mail_accounts (
  user_id        TEXT PRIMARY KEY,
  email_address  TEXT NOT NULL UNIQUE COLLATE NOCASE,
  display_name   TEXT NOT NULL DEFAULT '',
  smtp_username  TEXT NOT NULL DEFAULT '',
  enabled        INTEGER NOT NULL DEFAULT 1,
  updated_at     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ring_mail_messages (
  msg_id           TEXT PRIMARY KEY,
  owner_user_id    TEXT NOT NULL,
  folder           TEXT NOT NULL CHECK(folder IN ('inbox','sent')),
  from_addr        TEXT NOT NULL,
  from_user_id     TEXT,
  to_json          TEXT NOT NULL,
  cc_json          TEXT NOT NULL DEFAULT '[]',
  subject          TEXT NOT NULL,
  body_text        TEXT NOT NULL,
  attachments_json TEXT NOT NULL DEFAULT '[]',
  in_reply_to      TEXT,
  message_id       TEXT NOT NULL,
  source           TEXT NOT NULL DEFAULT 'local',
  is_read          INTEGER NOT NULL DEFAULT 0,
  created_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_mail_owner
  ON ring_mail_messages(owner_user_id, folder, created_at DESC);
CREATE TABLE IF NOT EXISTS ring_mail_peers (
  peer_id         TEXT PRIMARY KEY,
  name            TEXT NOT NULL,
  base_url        TEXT NOT NULL,
  cidr            TEXT NOT NULL,
  ca_pem_path     TEXT NOT NULL DEFAULT '',
  tls_fingerprint TEXT NOT NULL DEFAULT '',
  domain          TEXT NOT NULL,
  enabled         INTEGER NOT NULL DEFAULT 1,
  created_at      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ring_mail_relay_queue (
  queue_id        TEXT PRIMARY KEY,
  peer_id         TEXT NOT NULL,
  sender_user_id  TEXT NOT NULL,
  envelope_json   TEXT NOT NULL,
  idempotency_key TEXT NOT NULL UNIQUE,
  attempts        INTEGER NOT NULL DEFAULT 0,
  next_retry_at   TEXT NOT NULL,
  last_error      TEXT,
  state           TEXT NOT NULL CHECK(state IN ('queued','delivered','failed')),
  created_at      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ring_mail_nonces (
  key_id   TEXT NOT NULL,
  nonce    TEXT NOT NULL,
  seen_at  TEXT NOT NULL,
  PRIMARY KEY(key_id, nonce)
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

        // CW-05 additive idempotent migrations (keeping user_version = 2).
        ensure_column_exists(
            &conn,
            "ring_memory",
            "inclusion",
            "ALTER TABLE ring_memory ADD COLUMN inclusion TEXT NOT NULL DEFAULT 'relevant';",
        )?;
        ensure_column_exists(
            &conn,
            "ring_memory",
            "bot_id",
            "ALTER TABLE ring_memory ADD COLUMN bot_id TEXT;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_memory",
            "expires_at",
            "ALTER TABLE ring_memory ADD COLUMN expires_at TEXT;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_threads",
            "last_capture_turn",
            "ALTER TABLE ring_threads ADD COLUMN last_capture_turn INTEGER NOT NULL DEFAULT 0;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_threads",
            "last_capture_at",
            "ALTER TABLE ring_threads ADD COLUMN last_capture_at TEXT;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_threads",
            "pinned",
            "ALTER TABLE ring_threads ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_threads",
            "archived",
            "ALTER TABLE ring_threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;",
        )?;
        migrate_ring_memory_scope_constraint(&mut conn)?;
        {
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_CW05_SQL).map_err(sql_err)?;
            backfill_memory_fts_tx(&tx)?;
            tx.commit().map_err(sql_err)?;
        }
        {
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_CW08_SQL).map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
        }
        {
            // Per-user mailbox tables (Wave 1 mail store; idempotent).
            let tx = conn.transaction().map_err(sql_err)?;
            tx.execute_batch(MIGRATION_MAIL_SQL).map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
        }
        ensure_column_exists(
            &conn,
            "ring_routines",
            "until_at",
            "ALTER TABLE ring_routines ADD COLUMN until_at TEXT;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_routines",
            "last_status",
            "ALTER TABLE ring_routines ADD COLUMN last_status TEXT;",
        )?;
        ensure_column_exists(
            &conn,
            "ring_routines",
            "queued_trigger",
            "ALTER TABLE ring_routines ADD COLUMN queued_trigger INTEGER NOT NULL DEFAULT 0;",
        )?;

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
        let (id, _) = self.upsert_memory_with_taint_journaled(
            user_id,
            None,
            kind,
            key,
            value,
            "relevant",
            None,
            source_run_id,
            tainted,
            DEFAULT_MEMORY_CAP_CHARS,
        )?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_memory_with_taint_journaled(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        kind: &str,
        key: &str,
        value: &str,
        inclusion: &str,
        expires_at: Option<&str>,
        source_run_id: Option<&str>,
        tainted: bool,
        cap_chars: usize,
    ) -> RingResult<(i64, String)> {
        let norm_inclusion = validate_inclusion(inclusion)?;
        let norm_bot = normalize_opt_bot_id(bot_id);
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let res = upsert_memory_row_tx(
            &tx,
            user_id,
            norm_bot.as_deref(),
            kind,
            key,
            value,
            norm_inclusion,
            expires_at,
            source_run_id,
            tainted,
            cap_chars,
        )?;
        tx.commit().map_err(sql_err)?;
        Ok((res.item_id, res.journal_id))
    }

    pub fn list_memory_items(&self, user_id: &str) -> RingResult<Vec<MemoryItem>> {
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at
                 FROM ring_memory
                 WHERE user_id = ?1
                   AND tainted = 0
                   AND (expires_at IS NULL OR expires_at > ?2)
                 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, now], row_to_memory_item)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_memory_item(&self, user_id: &str, id: i64) -> RingResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let jid = delete_memory_row_tx(&tx, user_id, id)?;
        tx.commit().map_err(sql_err)?;
        Ok(jid.is_some())
    }

    pub fn create_memory_v2(
        &self,
        input: &CreateMemoryV2Input<'_>,
    ) -> RingResult<MemoryV2WriteResult> {
        if input.tainted {
            return Err(RingError::policy_denied("tainted runs cannot write memory"));
        }
        let user_id = input
            .source_run_id
            .and_then(|rid| self.get_run_user_id_opt(rid).ok().flatten())
            .unwrap_or_else(|| "local:u1".to_owned());
        self.create_memory_v2_for_user(&user_id, input)
    }

    pub fn create_memory_v2_for_user(
        &self,
        user_id: &str,
        input: &CreateMemoryV2Input<'_>,
    ) -> RingResult<MemoryV2WriteResult> {
        if input.tainted {
            return Err(RingError::policy_denied("tainted runs cannot write memory"));
        }
        let key = input.key.trim();
        let value = input.value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(RingError::invalid_input(
                "memory key and value must be non-empty",
            ));
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let res = match input.target.trim() {
            "about_me" | "profile" => {
                let category = match input.kind.trim() {
                    c @ ("style" | "preference" | "workflow" | "reaction") => c,
                    "fact" | "about_me" => "preference",
                    other => {
                        return Err(RingError::invalid_input(format!(
                            "invalid about_me memory kind '{other}'"
                        )));
                    }
                };
                let cap = if input.cap_chars == 0 {
                    ABOUT_ME_CAP_CHARS
                } else {
                    input.cap_chars.min(ABOUT_ME_CAP_CHARS)
                };
                upsert_profile_v2_tx(
                    &tx,
                    user_id,
                    category,
                    key,
                    value,
                    input.source_run_id.unwrap_or(""),
                    0.9,
                    false,
                    cap,
                )?
            }
            "coworker" | "memory" => {
                if !matches!(input.kind.trim(), "fact" | "project_folder" | "preference") {
                    return Err(RingError::invalid_input(format!(
                        "invalid memory kind '{}'",
                        input.kind
                    )));
                }
                let inclusion = validate_inclusion(input.inclusion.unwrap_or("relevant"))?;
                let norm_bot = normalize_opt_bot_id(input.bot_id);
                let cap = if input.cap_chars == 0 {
                    DEFAULT_MEMORY_CAP_CHARS
                } else {
                    input.cap_chars
                };
                let wrote = upsert_memory_row_tx(
                    &tx,
                    user_id,
                    norm_bot.as_deref(),
                    input.kind.trim(),
                    key,
                    value,
                    inclusion,
                    input.expires_at,
                    input.source_run_id,
                    false,
                    cap,
                )?;
                MemoryV2WriteResult {
                    item: serde_json::to_value(&wrote.item)
                        .map_err(|e| RingError::internal(format!("serialize memory item: {e}")))?,
                    journal_id: wrote.journal_id,
                }
            }
            other => {
                return Err(RingError::invalid_input(format!(
                    "invalid memory target '{other}'"
                )));
            }
        };
        tx.commit().map_err(sql_err)?;
        Ok(res)
    }

    pub fn patch_memory_v2(
        &self,
        user_id: &str,
        id: i64,
        value: Option<&str>,
        inclusion: Option<&str>,
        cap_chars: usize,
    ) -> RingResult<MemoryV2WriteResult> {
        let new_val = value.map(str::trim);
        if let Some(v) = new_val {
            if v.is_empty() {
                return Err(RingError::invalid_input("memory value must not be empty"));
            }
        }
        let new_inc = match inclusion {
            Some(i) => Some(validate_inclusion(i)?),
            None => None,
        };
        if new_val.is_none() && new_inc.is_none() {
            return Err(RingError::invalid_input(
                "patch requires 'value' or 'inclusion'",
            ));
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let existing: Option<(MemoryItem, Option<String>, bool)> = tx
            .query_row(
                "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
                 FROM ring_memory WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
                |row| Ok((row_to_memory_item(row)?, row.get::<_, Option<String>>(7)?, row.get::<_, i64>(9)? != 0)),
            )
            .optional()
            .map_err(sql_err)?;
        let Some((prev, _, prev_tainted)) = existing else {
            return Err(RingError::not_found(
                "not_found",
                format!("memory item '{id}' not found"),
            ));
        };

        let next_value = new_val.unwrap_or(&prev.value).to_owned();
        let next_inc = new_inc.unwrap_or(&prev.inclusion).to_owned();
        let cap = if cap_chars == 0 {
            DEFAULT_MEMORY_CAP_CHARS
        } else {
            cap_chars
        };
        let used_other = sum_memory_chars_tx(&tx, user_id, prev.bot_id.as_deref(), Some(id))?;
        let item_len = memory_char_len(&prev.key, &next_value);
        if used_other + item_len > cap {
            return Err(RingError::new(
                "memory_full",
                format!(
                    "coworker memory limit reached ({}/{cap} chars)",
                    used_other + item_len
                ),
            ));
        }

        let now = now_utc_rfc3339();
        let before_json = memory_snapshot_json(user_id, &prev, prev_tainted);
        tx.execute(
            "UPDATE ring_memory SET value = ?1, inclusion = ?2, updated_at = ?3 WHERE id = ?4 AND user_id = ?5",
            params![&next_value, &next_inc, &now, id, user_id],
        )
        .map_err(sql_err)?;
        sync_memory_fts_tx(
            &tx,
            id,
            user_id,
            prev.bot_id.as_deref(),
            &prev.kind,
            &prev.key,
            &next_value,
            prev_tainted,
        )?;

        let updated = MemoryItem {
            value: next_value,
            inclusion: next_inc,
            updated_at: now.clone(),
            ..prev
        };
        let after_json = memory_snapshot_json(user_id, &updated, prev_tainted);
        let journal_id = insert_memory_journal_tx(
            &tx,
            user_id,
            updated.bot_id.as_deref(),
            "update",
            "memory",
            &updated.key,
            Some(&before_json),
            Some(&after_json),
            updated.source_run_id.as_deref(),
            prev_tainted,
            &now,
        )?;
        tx.commit().map_err(sql_err)?;
        Ok(MemoryV2WriteResult {
            item: serde_json::to_value(&updated)
                .map_err(|e| RingError::internal(format!("serialize memory item: {e}")))?,
            journal_id,
        })
    }

    pub fn delete_memory_v2(&self, user_id: &str, id: i64, target: &str) -> RingResult<String> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let jid = match target.trim() {
            "about_me" | "profile" => delete_profile_row_tx(&tx, user_id, id)?,
            "coworker" | "memory" | "" => delete_memory_row_tx(&tx, user_id, id)?,
            other => {
                return Err(RingError::invalid_input(format!(
                    "invalid memory target '{other}'"
                )));
            }
        }
        .ok_or_else(|| {
            RingError::not_found("not_found", format!("memory item '{id}' not found"))
        })?;
        tx.commit().map_err(sql_err)?;
        Ok(jid)
    }

    /// Atomically clear all entries for `target` (`coworker` scoped optionally by `bot_id`, or
    /// `about_me`), recording one batch journal entry for atomic Undo.
    pub fn clear_memory_v2(
        &self,
        user_id: &str,
        target: &str,
        bot_id: Option<&str>,
    ) -> RingResult<(usize, String)> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let now = now_utc_rfc3339();
        let res = match target.trim() {
            "about_me" | "profile" => {
                let entries = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
                             FROM ring_profile WHERE user_id = ?1 ORDER BY id ASC",
                        )
                        .map_err(sql_err)?;
                    let rows = stmt
                        .query_map(params![user_id], row_to_profile)
                        .map_err(sql_err)?;
                    let mut out = Vec::new();
                    for r in rows {
                        out.push(r.map_err(sql_err)?);
                    }
                    out
                };
                if entries.is_empty() {
                    return Ok((0, String::new()));
                }
                let count = entries.len();
                let tainted = entries.iter().any(|e| e.tainted);
                let before_json = serde_json::to_string(&entries)
                    .map_err(|e| RingError::internal(e.to_string()))?;
                tx.execute(
                    "DELETE FROM ring_profile WHERE user_id = ?1",
                    params![user_id],
                )
                .map_err(sql_err)?;
                let jid = insert_memory_journal_tx(
                    &tx,
                    user_id,
                    None,
                    "clear",
                    "profile",
                    "*",
                    Some(&before_json),
                    None,
                    None,
                    tainted,
                    &now,
                )?;
                (count, jid)
            }
            "coworker" | "memory" | "" => {
                let norm_bot = normalize_opt_bot_id(bot_id);
                let snaps = {
                    let mut out = Vec::new();
                    if let Some(bid) = norm_bot.as_deref() {
                        let mut stmt = tx
                            .prepare(
                                "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
                                 FROM ring_memory WHERE user_id = ?1 AND bot_id = ?2 ORDER BY id ASC",
                            )
                            .map_err(sql_err)?;
                        let rows = stmt
                            .query_map(params![user_id, bid], |row| {
                                Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0))
                            })
                            .map_err(sql_err)?;
                        for r in rows {
                            let (item, tainted) = r.map_err(sql_err)?;
                            out.push(build_memory_snapshot(user_id, &item, tainted));
                        }
                    } else {
                        let mut stmt = tx
                            .prepare(
                                "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
                                 FROM ring_memory WHERE user_id = ?1 ORDER BY id ASC",
                            )
                            .map_err(sql_err)?;
                        let rows = stmt
                            .query_map(params![user_id], |row| {
                                Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0))
                            })
                            .map_err(sql_err)?;
                        for r in rows {
                            let (item, tainted) = r.map_err(sql_err)?;
                            out.push(build_memory_snapshot(user_id, &item, tainted));
                        }
                    }
                    out
                };
                if snaps.is_empty() {
                    return Ok((0, String::new()));
                }
                let count = snaps.len();
                let tainted = snaps.iter().any(|s| s.tainted);
                let before_json = serde_json::to_string(&snaps)
                    .map_err(|e| RingError::internal(e.to_string()))?;
                for snap in &snaps {
                    tx.execute(
                        "DELETE FROM ring_memory_fts WHERE mem_id = ?1",
                        params![snap.id],
                    )
                    .map_err(sql_err)?;
                }
                if let Some(bid) = norm_bot.as_deref() {
                    tx.execute(
                        "DELETE FROM ring_memory WHERE user_id = ?1 AND bot_id = ?2",
                        params![user_id, bid],
                    )
                    .map_err(sql_err)?;
                } else {
                    tx.execute(
                        "DELETE FROM ring_memory WHERE user_id = ?1",
                        params![user_id],
                    )
                    .map_err(sql_err)?;
                }
                let jid = insert_memory_journal_tx(
                    &tx,
                    user_id,
                    norm_bot.as_deref(),
                    "clear",
                    "memory",
                    "*",
                    Some(&before_json),
                    None,
                    None,
                    tainted,
                    &now,
                )?;
                (count, jid)
            }
            other => {
                return Err(RingError::invalid_input(format!(
                    "invalid memory target '{other}'"
                )));
            }
        };
        tx.commit().map_err(sql_err)?;
        Ok(res)
    }

    pub fn list_memory_v2(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        coworker_cap: usize,
    ) -> RingResult<GroupedMemoryResponse> {
        let cap = if coworker_cap == 0 {
            DEFAULT_MEMORY_CAP_CHARS
        } else {
            coworker_cap
        };
        let norm_bot = normalize_opt_bot_id(bot_id);
        let about_me = self.list_profile(user_id, false)?;
        let about_me_chars: usize = about_me
            .iter()
            .map(|p| memory_char_len(&p.key, &p.value))
            .sum();

        let conn = self.lock()?;
        let mut stmt = if let Some(bid) = norm_bot.as_deref() {
            let mut s = conn
                .prepare(
                    "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at
                     FROM ring_memory
                     WHERE user_id = ?1 AND tainted = 0 AND bot_id = ?2
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(sql_err)?;
            let rows = s
                .query_map(params![user_id, bid], row_to_memory_item)
                .map_err(sql_err)?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r.map_err(sql_err)?);
            }
            drop(s);
            items
        } else {
            let mut s = conn
                .prepare(
                    "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at
                     FROM ring_memory
                     WHERE user_id = ?1 AND tainted = 0
                     ORDER BY updated_at DESC, id DESC",
                )
                .map_err(sql_err)?;
            let rows = s
                .query_map(params![user_id], row_to_memory_item)
                .map_err(sql_err)?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r.map_err(sql_err)?);
            }
            drop(s);
            items
        };

        let mut always = Vec::new();
        let mut relevant = Vec::new();
        let mut coworker_chars = 0usize;
        for item in stmt.drain(..) {
            coworker_chars += memory_char_len(&item.key, &item.value);
            if item.inclusion == "always" {
                always.push(item);
            } else {
                relevant.push(item);
            }
        }

        Ok(GroupedMemoryResponse {
            about_me,
            coworker_memory: CoworkerMemoryGroups { always, relevant },
            stats: MemoryStats {
                about_me_chars,
                about_me_cap: ABOUT_ME_CAP_CHARS,
                coworker_chars,
                coworker_cap: cap,
            },
        })
    }

    pub fn list_always_memory(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
    ) -> RingResult<Vec<MemoryItem>> {
        let norm_bot = normalize_opt_bot_id(bot_id);
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at
                 FROM ring_memory
                 WHERE user_id = ?1
                   AND tainted = 0
                   AND inclusion = 'always'
                   AND (bot_id IS NULL OR (?2 IS NOT NULL AND bot_id = ?2))
                   AND (expires_at IS NULL OR expires_at > ?3)
                 ORDER BY CASE WHEN bot_id = ?2 THEN 0 ELSE 1 END, updated_at DESC, id DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, norm_bot, now], row_to_memory_item)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn search_relevant_memory_fts(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> RingResult<Vec<MemoryItem>> {
        let Some(fts) = build_safe_fts_query(query) else {
            return Ok(Vec::new());
        };
        let norm_bot = normalize_opt_bot_id(bot_id);
        let now = now_utc_rfc3339();
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.bot_id, m.kind, m.key, m.value, m.inclusion, m.expires_at, m.source_run_id, m.updated_at
                 FROM ring_memory_fts f
                 JOIN ring_memory m ON m.id = f.mem_id
                 WHERE ring_memory_fts MATCH ?1
                   AND m.user_id = ?2
                   AND m.tainted = 0
                   AND m.inclusion = 'relevant'
                   AND (m.bot_id IS NULL OR (?3 IS NOT NULL AND m.bot_id = ?3))
                   AND (m.expires_at IS NULL OR m.expires_at > ?4)
                 ORDER BY CASE WHEN m.bot_id = ?3 THEN 0 ELSE 1 END, bm25(ring_memory_fts) ASC, m.updated_at DESC, m.id DESC
                 LIMIT ?5",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![fts, user_id, norm_bot, now, cap],
                row_to_memory_item,
            )
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn list_memory_journal(
        &self,
        user_id: &str,
        limit: usize,
    ) -> RingResult<Vec<MemoryJournalEntry>> {
        let cap = limit.clamp(1, 500) as i64;
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, journal_id, user_id, bot_id, op, target_kind, item_key, before_json, after_json, source_run_id, tainted, undone, created_at, undone_at
                 FROM ring_memory_journal
                 WHERE user_id = ?1
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?2",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, cap], row_to_memory_journal)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn undo_memory_journal(
        &self,
        user_id: &str,
        journal_id: &str,
    ) -> RingResult<MemoryJournalEntry> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let entry: Option<MemoryJournalEntry> = tx
            .query_row(
                "SELECT id, journal_id, user_id, bot_id, op, target_kind, item_key, before_json, after_json, source_run_id, tainted, undone, created_at, undone_at
                 FROM ring_memory_journal
                 WHERE journal_id = ?1 AND user_id = ?2",
                params![journal_id, user_id],
                row_to_memory_journal,
            )
            .optional()
            .map_err(sql_err)?;
        let Some(entry) = entry else {
            return Err(RingError::not_found(
                "journal_not_found",
                format!("memory journal '{journal_id}' not found"),
            ));
        };
        if entry.undone || entry.op == "undo" {
            return Err(RingError::new(
                "not_undoable",
                format!("memory journal '{journal_id}' is already undone or not undoable"),
            ));
        }

        let now = now_utc_rfc3339();
        replay_memory_journal_undo_tx(&tx, &entry)?;

        tx.execute(
            "UPDATE ring_memory_journal SET undone = 1, undone_at = ?1 WHERE journal_id = ?2",
            params![&now, journal_id],
        )
        .map_err(sql_err)?;

        let undo_jid = insert_memory_journal_tx(
            &tx,
            user_id,
            entry.bot_id.as_deref(),
            "undo",
            &entry.target_kind,
            &entry.item_key,
            entry.after_json.as_deref(),
            entry.before_json.as_deref(),
            entry.source_run_id.as_deref(),
            entry.tainted,
            &now,
        )?;
        let undo_row = tx
            .query_row(
                "SELECT id, journal_id, user_id, bot_id, op, target_kind, item_key, before_json, after_json, source_run_id, tainted, undone, created_at, undone_at
                 FROM ring_memory_journal WHERE journal_id = ?1",
                params![&undo_jid],
                row_to_memory_journal,
            )
            .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(undo_row)
    }

    pub fn tidy_memory(&self, user_id: &str, now_rfc3339: &str) -> RingResult<MemoryTidyReport> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let mut report = MemoryTidyReport::default();

        // 1. Delete TTL-expired entries deterministically and journal each removal.
        let mut expired_ids = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT id FROM ring_memory WHERE user_id = ?1 AND expires_at IS NOT NULL AND expires_at <= ?2 ORDER BY id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![user_id, now_rfc3339], |row| row.get::<_, i64>(0))
                .map_err(sql_err)?;
            for r in rows {
                expired_ids.push(r.map_err(sql_err)?);
            }
        }
        for id in expired_ids {
            if let Some(jid) = delete_memory_row_tx(&tx, user_id, id)? {
                report.expired_deleted += 1;
                report.journal_ids.push(jid);
            }
        }

        // 2. Dedupe exact and near-duplicate entries within the same (bot_id, kind) scope.
        let mut candidates: Vec<(MemoryItem, bool)> = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
                     FROM ring_memory
                     WHERE user_id = ?1 AND tainted = 0
                     ORDER BY CASE WHEN inclusion = 'always' THEN 0 ELSE 1 END, updated_at DESC, id DESC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![user_id], |row| {
                    Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0))
                })
                .map_err(sql_err)?;
            for r in rows {
                candidates.push(r.map_err(sql_err)?);
            }
        }

        let mut kept: Vec<MemoryItem> = Vec::new();
        let mut dupes_to_remove: Vec<(MemoryItem, MemoryItem)> = Vec::new();
        for (item, _) in candidates {
            if let Some(winner) = kept.iter().find(|k| {
                k.bot_id == item.bot_id && k.kind == item.kind && is_memory_near_duplicate(k, &item)
            }) {
                dupes_to_remove.push((item, winner.clone()));
            } else {
                kept.push(item);
            }
        }

        for (loser, winner) in dupes_to_remove {
            let before_json = memory_snapshot_json(user_id, &loser, false);
            let after_json = memory_snapshot_json(user_id, &winner, false);
            tx.execute(
                "DELETE FROM ring_memory WHERE id = ?1 AND user_id = ?2",
                params![loser.id, user_id],
            )
            .map_err(sql_err)?;
            tx.execute(
                "DELETE FROM ring_memory_fts WHERE mem_id = ?1",
                params![loser.id],
            )
            .map_err(sql_err)?;
            let jid = insert_memory_journal_tx(
                &tx,
                user_id,
                loser.bot_id.as_deref(),
                "consolidate",
                "memory",
                &loser.key,
                Some(&before_json),
                Some(&after_json),
                loser.source_run_id.as_deref(),
                false,
                now_rfc3339,
            )?;
            report.duplicates_removed += 1;
            report.journal_ids.push(jid);
        }

        tx.commit().map_err(sql_err)?;
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_card(
        &self,
        thread_id: Option<&str>,
        run_id: Option<&str>,
        user_id: &str,
        kind: &str,
        approval_id: Option<&str>,
        expires_at: Option<&str>,
        payload_json: &str,
    ) -> RingResult<RingCardRow> {
        let card_id = generate_prefixed_id("crd_", 12);
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_cards (card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?8, NULL, ?9, NULL)",
            params![
                &card_id,
                thread_id,
                run_id,
                user_id,
                kind,
                approval_id,
                expires_at,
                payload_json,
                &now,
            ],
        )
        .map_err(sql_err)?;
        conn.query_row(
            "SELECT card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at
             FROM ring_cards WHERE card_id = ?1",
            params![&card_id],
            row_to_card,
        )
        .map_err(sql_err)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_routine_approval_card(
        &self,
        thread_id: Option<&str>,
        run_id: Option<&str>,
        user_id: &str,
        approval_id: Option<&str>,
        payload_json: &str,
        now_rfc3339: Option<&str>,
    ) -> RingResult<RingCardRow> {
        let base_dt = match now_rfc3339 {
            Some(ts) => chrono::DateTime::parse_from_rfc3339(ts)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .map_err(|e| {
                    RingError::invalid_input(format!("invalid rfc3339 timestamp '{ts}': {e}"))
                })?,
            None => chrono::Utc::now(),
        };
        let expires_dt = base_dt + chrono::Duration::hours(ROUTINE_CARD_TTL_HOURS);
        let expires_at = expires_dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        self.insert_card(
            thread_id,
            run_id,
            user_id,
            "approval",
            approval_id,
            Some(&expires_at),
            payload_json,
        )
    }

    pub fn get_card(&self, card_id: &str) -> RingResult<Option<RingCardRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at
             FROM ring_cards WHERE card_id = ?1",
            params![card_id],
            row_to_card,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_cards_for_run(&self, run_id: &str) -> RingResult<Vec<RingCardRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at
                 FROM ring_cards WHERE run_id = ?1 ORDER BY created_at DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![run_id], row_to_card)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn update_card_status(
        &self,
        card_id: &str,
        status: &str,
        resolution_json: Option<&str>,
    ) -> RingResult<bool> {
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        let affected = conn
            .execute(
                "UPDATE ring_cards SET status = ?1, resolution_json = COALESCE(?2, resolution_json), resolved_at = ?3 WHERE card_id = ?4 AND status = 'pending'",
                params![status, resolution_json, &now, card_id],
            )
            .map_err(sql_err)?;
        if affected > 0 {
            let tab = if status == "pending" {
                "needs_you"
            } else {
                "done"
            };
            let _ = conn.execute(
                "UPDATE ring_inbox SET tab = ?1, resolved_at = CASE WHEN ?1 = 'done' THEN ?2 ELSE resolved_at END WHERE card_id = ?3",
                params![tab, &now, card_id],
            );
        }
        Ok(affected > 0)
    }

    pub fn deactivate_pending_cards_for_run(&self, run_id: &str) -> RingResult<Vec<RingCardRow>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let now = now_utc_rfc3339();
        let mut ids = Vec::new();
        {
            let mut stmt = tx
                .prepare("SELECT card_id FROM ring_cards WHERE run_id = ?1 AND status = 'pending'")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![run_id], |r| r.get::<_, String>(0))
                .map_err(sql_err)?;
            for r in rows {
                ids.push(r.map_err(sql_err)?);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        tx.execute(
            "UPDATE ring_cards SET status = 'inactive', resolved_at = ?1 WHERE run_id = ?2 AND status = 'pending'",
            params![&now, run_id],
        )
        .map_err(sql_err)?;
        let _ = tx.execute(
            "UPDATE ring_inbox SET tab = 'done', resolved_at = ?1 WHERE run_id = ?2 AND tab = 'needs_you'",
            params![&now, run_id],
        );
        let mut out = Vec::new();
        for cid in ids {
            if let Some(card) = tx
                .query_row(
                    "SELECT card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at
                     FROM ring_cards WHERE card_id = ?1",
                    params![cid],
                    row_to_card,
                )
                .optional()
                .map_err(sql_err)?
            {
                out.push(card);
            }
        }
        tx.commit().map_err(sql_err)?;
        Ok(out)
    }

    pub fn expire_due_cards(&self, now_rfc3339: &str) -> RingResult<Vec<RingCardRow>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let mut ids = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT card_id FROM ring_cards
                     WHERE status = 'pending' AND expires_at IS NOT NULL AND expires_at <= ?1",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![now_rfc3339], |r| r.get::<_, String>(0))
                .map_err(sql_err)?;
            for r in rows {
                ids.push(r.map_err(sql_err)?);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let deny_json = r#"{"action":"deny","reason":"expired_24h"}"#;
        tx.execute(
            "UPDATE ring_cards
             SET status = 'expired', resolution_json = ?1, resolved_at = ?2
             WHERE status = 'pending' AND expires_at IS NOT NULL AND expires_at <= ?2",
            params![deny_json, now_rfc3339],
        )
        .map_err(sql_err)?;
        let mut out = Vec::new();
        for cid in ids {
            let _ = tx.execute(
                "UPDATE ring_inbox SET tab = 'done', resolved_at = ?1 WHERE card_id = ?2",
                params![now_rfc3339, &cid],
            );
            if let Some(card) = tx
                .query_row(
                    "SELECT card_id, thread_id, run_id, user_id, kind, status, approval_id, expires_at, payload_json, resolution_json, created_at, resolved_at
                     FROM ring_cards WHERE card_id = ?1",
                    params![cid],
                    row_to_card,
                )
                .optional()
                .map_err(sql_err)?
            {
                out.push(card);
            }
        }
        tx.commit().map_err(sql_err)?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_inbox_item(
        &self,
        item_id: Option<&str>,
        user_id: &str,
        tab: &str,
        source: &str,
        thread_id: Option<&str>,
        run_id: Option<&str>,
        routine_id: Option<&str>,
        card_id: Option<&str>,
        title: &str,
        summary: &str,
        ref_json: &str,
    ) -> RingResult<String> {
        let id = item_id
            .map(str::to_owned)
            .unwrap_or_else(|| generate_prefixed_id("inb_", 12));
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR REPLACE INTO ring_inbox (item_id, user_id, tab, source, thread_id, run_id, routine_id, card_id, title, summary, ref_json, read_at, resolved_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, ?12)",
            params![
                &id,
                user_id,
                tab,
                source,
                thread_id,
                run_id,
                routine_id,
                card_id,
                title,
                summary,
                ref_json,
                &now,
            ],
        )
        .map_err(sql_err)?;
        Ok(id)
    }

    pub fn list_inbox(
        &self,
        user_id: &str,
        tab: Option<&str>,
        limit: usize,
    ) -> RingResult<Vec<RingInboxRow>> {
        let conn = self.lock()?;
        let cap = limit.max(1) as i64;
        let sql = if tab.is_some() {
            "SELECT item_id, user_id, tab, source, thread_id, run_id, routine_id, card_id, title, summary, ref_json, read_at, resolved_at, created_at
             FROM ring_inbox WHERE user_id = ?1 AND tab = ?2 ORDER BY created_at DESC LIMIT ?3"
        } else {
            "SELECT item_id, user_id, tab, source, thread_id, run_id, routine_id, card_id, title, summary, ref_json, read_at, resolved_at, created_at
             FROM ring_inbox WHERE user_id = ?1 ORDER BY created_at DESC LIMIT ?2"
        };
        let mut stmt = conn.prepare(sql).map_err(sql_err)?;
        let rows = if let Some(t) = tab {
            stmt.query_map(params![user_id, t, cap], row_to_inbox_item)
                .map_err(sql_err)?
        } else {
            stmt.query_map(params![user_id, cap], row_to_inbox_item)
                .map_err(sql_err)?
        };
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn count_inbox_tabs(&self, user_id: &str) -> RingResult<(usize, usize, usize)> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT tab, COUNT(*) FROM ring_inbox WHERE user_id = ?1 GROUP BY tab")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(sql_err)?;
        let (mut needs_you, mut fyi, mut done) = (0usize, 0usize, 0usize);
        for row in rows {
            let (tab, cnt) = row.map_err(sql_err)?;
            let n = cnt.max(0) as usize;
            match tab.as_str() {
                "needs_you" => needs_you = n,
                "fyi" => fyi = n,
                "done" => done = n,
                _ => {}
            }
        }
        Ok((needs_you, fyi, done))
    }

    pub fn get_inbox_item(&self, item_id: &str) -> RingResult<Option<RingInboxRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT item_id, user_id, tab, source, thread_id, run_id, routine_id, card_id, title, summary, ref_json, read_at, resolved_at, created_at
             FROM ring_inbox WHERE item_id = ?1",
            params![item_id],
            row_to_inbox_item,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn resolve_inbox_item(
        &self,
        item_id: &str,
        tab: &str,
        ref_json: &str,
    ) -> RingResult<Option<RingInboxRow>> {
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        let affected = conn
            .execute(
                "UPDATE ring_inbox
                 SET tab = ?1, ref_json = ?2, read_at = COALESCE(read_at, ?3), resolved_at = ?3
                 WHERE item_id = ?4",
                params![tab, ref_json, &now, item_id],
            )
            .map_err(sql_err)?;
        if affected == 0 {
            return Ok(None);
        }
        conn.query_row(
            "SELECT item_id, user_id, tab, source, thread_id, run_id, routine_id, card_id, title, summary, ref_json, read_at, resolved_at, created_at
             FROM ring_inbox WHERE item_id = ?1",
            params![item_id],
            row_to_inbox_item,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn insert_routine(&self, inp: &CreateRoutineInput) -> RingResult<RoutineRow> {
        let title = inp.title_sentence.trim();
        let schedule = inp.schedule.trim();
        let mode = inp.mode.trim().to_ascii_lowercase();
        let trigger_kind = inp.trigger_kind.trim().to_ascii_lowercase();
        if title.is_empty() {
            return Err(RingError::invalid_input("title_sentence must not be empty"));
        }
        if !matches!(mode.as_str(), "watch" | "tell" | "act") {
            return Err(RingError::invalid_input(format!(
                "invalid routine mode '{mode}' (expected watch|tell|act)"
            )));
        }
        if !matches!(trigger_kind.as_str(), "schedule" | "watch" | "check_back") {
            return Err(RingError::invalid_input(format!(
                "invalid trigger_kind '{trigger_kind}' (expected schedule|watch|check_back)"
            )));
        }
        crate::ring::routines::parse_routine_schedule(schedule)?;
        let now = now_utc_rfc3339();
        let next_run = match &inp.next_run_at {
            Some(n) => Some(n.clone()),
            None => crate::ring::routines::next_occurrence_after_str(schedule, &now)?,
        };
        let id = generate_prefixed_id("rtn_", 12);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_routines (
                id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                slots_json, mode, watch_query_json, last_hash, quiet_hours,
                missed_policy, overlap_policy, run_location, until_at,
                enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                created_from_run_id, thread_id, queued_trigger, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, NULL, ?11,
                ?12, ?13, ?14, ?15,
                1, 0, NULL, NULL, NULL, ?16,
                ?17, ?18, 0, ?19, ?19
             )",
            params![
                &id,
                &inp.user_id,
                &inp.bot_id,
                title,
                &trigger_kind,
                schedule,
                &inp.recipe_id,
                &inp.slots_json,
                &mode,
                &inp.watch_query_json,
                &inp.quiet_hours,
                inp.missed_policy.as_str(),
                inp.overlap_policy.as_str(),
                inp.run_location.as_str(),
                inp.until_at.as_deref(),
                next_run.as_deref(),
                inp.created_from_run_id.as_deref(),
                inp.thread_id.as_deref(),
                &now,
            ],
        )
        .map_err(sql_err)?;
        drop(conn);
        self.get_routine(&id)?
            .ok_or_else(|| RingError::internal("inserted routine missing"))
    }

    pub fn get_routine(&self, id: &str) -> RingResult<Option<RoutineRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                    slots_json, mode, watch_query_json, last_hash, quiet_hours,
                    missed_policy, overlap_policy, run_location, until_at,
                    enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                    created_from_run_id, thread_id, queued_trigger, created_at, updated_at
             FROM ring_routines WHERE id = ?1",
            params![id],
            row_to_routine,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn get_routine_for_user(&self, user_id: &str, id: &str) -> RingResult<Option<RoutineRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                    slots_json, mode, watch_query_json, last_hash, quiet_hours,
                    missed_policy, overlap_policy, run_location, until_at,
                    enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                    created_from_run_id, thread_id, queued_trigger, created_at, updated_at
             FROM ring_routines WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
            row_to_routine,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_routines(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
    ) -> RingResult<Vec<RoutineRow>> {
        let conn = self.lock()?;
        let sql = if bot_id.is_some() {
            "SELECT id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                    slots_json, mode, watch_query_json, last_hash, quiet_hours,
                    missed_policy, overlap_policy, run_location, until_at,
                    enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                    created_from_run_id, thread_id, queued_trigger, created_at, updated_at
             FROM ring_routines WHERE user_id = ?1 AND bot_id = ?2 ORDER BY created_at DESC"
        } else {
            "SELECT id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                    slots_json, mode, watch_query_json, last_hash, quiet_hours,
                    missed_policy, overlap_policy, run_location, until_at,
                    enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                    created_from_run_id, thread_id, queued_trigger, created_at, updated_at
             FROM ring_routines WHERE user_id = ?1 ORDER BY created_at DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(sql_err)?;
        let rows = if let Some(b) = bot_id {
            stmt.query_map(params![user_id, b], row_to_routine)
                .map_err(sql_err)?
        } else {
            stmt.query_map(params![user_id], row_to_routine)
                .map_err(sql_err)?
        };
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn list_due_or_queued_routines(&self, now_rfc3339: &str) -> RingResult<Vec<RoutineRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, user_id, bot_id, title_sentence, trigger_kind, schedule, recipe_id,
                        slots_json, mode, watch_query_json, last_hash, quiet_hours,
                        missed_policy, overlap_policy, run_location, until_at,
                        enabled, fail_count, running_since, last_run_at, last_status, next_run_at,
                        created_from_run_id, thread_id, queued_trigger, created_at, updated_at
                 FROM ring_routines
                 WHERE enabled = 1
                   AND (
                        (next_run_at IS NOT NULL AND next_run_at <= ?1)
                        OR (queued_trigger = 1 AND running_since IS NULL)
                   )
                 ORDER BY next_run_at ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![now_rfc3339], row_to_routine)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn patch_routine(
        &self,
        user_id: &str,
        id: &str,
        patch: &PatchRoutineInput,
    ) -> RingResult<Option<RoutineRow>> {
        let Some(existing) = self.get_routine_for_user(user_id, id)? else {
            return Ok(None);
        };
        let schedule = match &patch.schedule {
            Some(s) => {
                crate::ring::routines::parse_routine_schedule(s.trim())?;
                s.trim().to_owned()
            }
            None => existing.schedule.clone(),
        };
        let mode = match &patch.mode {
            Some(m) => {
                let lower = m.trim().to_ascii_lowercase();
                if !matches!(lower.as_str(), "watch" | "tell" | "act") {
                    return Err(RingError::invalid_input(format!(
                        "invalid routine mode '{lower}'"
                    )));
                }
                lower
            }
            None => existing.mode.clone(),
        };
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let quiet_hours = patch
            .quiet_hours
            .as_deref()
            .unwrap_or(&existing.quiet_hours)
            .to_owned();
        let missed = patch.missed_policy.unwrap_or(existing.missed_policy);
        let overlap = patch.overlap_policy.unwrap_or(existing.overlap_policy);
        let run_loc = patch.run_location.unwrap_or(existing.run_location);
        let until_at = match &patch.until_at {
            Some(v) => v.clone(),
            None => existing.until_at.clone(),
        };
        let next_run_at = match &patch.next_run_at {
            Some(v) => v.clone(),
            None if patch.schedule.is_some() => {
                crate::ring::routines::next_occurrence_after_str(&schedule, &now_utc_rfc3339())?
            }
            None => existing.next_run_at.clone(),
        };
        let fail_count = if patch.enabled == Some(true) && !existing.enabled {
            0
        } else {
            existing.fail_count
        };
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines
             SET enabled = ?1, schedule = ?2, quiet_hours = ?3, mode = ?4,
                 missed_policy = ?5, overlap_policy = ?6, run_location = ?7,
                 until_at = ?8, next_run_at = ?9, fail_count = ?10, updated_at = ?11
             WHERE id = ?12 AND user_id = ?13",
            params![
                if enabled { 1 } else { 0 },
                &schedule,
                &quiet_hours,
                &mode,
                missed.as_str(),
                overlap.as_str(),
                run_loc.as_str(),
                until_at.as_deref(),
                next_run_at.as_deref(),
                fail_count,
                &now,
                id,
                user_id,
            ],
        )
        .map_err(sql_err)?;
        drop(conn);
        self.get_routine_for_user(user_id, id)
    }

    pub fn delete_routine(&self, user_id: &str, id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM ring_routines WHERE id = ?1 AND user_id = ?2",
                params![id, user_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn set_routine_next_run_and_queue(
        &self,
        id: &str,
        next_run_at: Option<&str>,
        queued_trigger: bool,
    ) -> RingResult<()> {
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines SET next_run_at = ?1, queued_trigger = ?2, updated_at = ?3 WHERE id = ?4",
            params![next_run_at, if queued_trigger { 1 } else { 0 }, &now, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn set_routine_queued_trigger(&self, id: &str, queued: bool) -> RingResult<()> {
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines SET queued_trigger = ?1, last_status = CASE WHEN ?1 = 1 THEN 'queued' ELSE last_status END, updated_at = ?2 WHERE id = ?3",
            params![if queued { 1 } else { 0 }, &now, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn mark_routine_running(&self, id: &str, started_at: &str) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines SET running_since = ?1, last_status = 'running', updated_at = ?1 WHERE id = ?2",
            params![started_at, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn clear_routine_running(
        &self,
        id: &str,
        last_status: Option<&str>,
        last_run_at: Option<&str>,
    ) -> RingResult<()> {
        let now = last_run_at
            .map(str::to_owned)
            .unwrap_or_else(now_utc_rfc3339);
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines
             SET running_since = NULL,
                 last_status = COALESCE(?1, last_status),
                 last_run_at = COALESCE(?2, last_run_at),
                 updated_at = ?3
             WHERE id = ?4",
            params![last_status, last_run_at, &now, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn update_routine_watch_hash(&self, id: &str, hash: &str, at: &str) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines
             SET last_hash = ?1, fail_count = 0, last_run_at = ?2, last_status = 'done', running_since = NULL, updated_at = ?2
             WHERE id = ?3",
            params![hash, at, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn record_routine_success(
        &self,
        id: &str,
        finished_at: &str,
        disable_after: bool,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routines
             SET fail_count = 0,
                 running_since = NULL,
                 last_run_at = ?1,
                 last_status = 'done',
                 enabled = CASE WHEN ?2 = 1 THEN 0 ELSE enabled END,
                 next_run_at = CASE WHEN ?2 = 1 THEN NULL ELSE next_run_at END,
                 updated_at = ?1
             WHERE id = ?3",
            params![finished_at, if disable_after { 1 } else { 0 }, id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn record_routine_failure(
        &self,
        id: &str,
        finished_at: &str,
        max_failures: i64,
    ) -> RingResult<(i64, bool)> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let cur: i64 = tx
            .query_row(
                "SELECT fail_count FROM ring_routines WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?
            .unwrap_or(0);
        let next_fail = cur + 1;
        let disabled = next_fail >= max_failures;
        tx.execute(
            "UPDATE ring_routines
             SET fail_count = ?1,
                 running_since = NULL,
                 last_run_at = ?2,
                 last_status = 'failed',
                 enabled = CASE WHEN ?3 = 1 THEN 0 ELSE enabled END,
                 updated_at = ?2
             WHERE id = ?4",
            params![next_fail, finished_at, if disabled { 1 } else { 0 }, id],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok((next_fail, disabled))
    }

    pub fn insert_routine_run(
        &self,
        routine_id: &str,
        run_id: Option<&str>,
        triggered_at: &str,
        gate_outcome: &str,
        notify_outcome: &str,
        status: &str,
    ) -> RingResult<RoutineRunRow> {
        let id = generate_prefixed_id("rrn_", 12);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_routine_runs (
                id, routine_id, run_id, triggered_at, finished_at, gate_outcome, notify_outcome, status, result_hash, summary, error
             ) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, NULL, '', NULL)",
            params![&id, routine_id, run_id, triggered_at, gate_outcome, notify_outcome, status],
        )
        .map_err(sql_err)?;
        drop(conn);
        self.get_routine_run(&id)?
            .ok_or_else(|| RingError::internal("inserted routine_run missing"))
    }

    pub fn get_routine_run(&self, id: &str) -> RingResult<Option<RoutineRunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, routine_id, run_id, triggered_at, finished_at, gate_outcome, notify_outcome, status, result_hash, summary, error
             FROM ring_routine_runs WHERE id = ?1",
            params![id],
            row_to_routine_run,
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn get_routine_run_by_run_id(&self, run_id: &str) -> RingResult<Option<RoutineRunRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, routine_id, run_id, triggered_at, finished_at, gate_outcome, notify_outcome, status, result_hash, summary, error
             FROM ring_routine_runs WHERE run_id = ?1 ORDER BY triggered_at DESC LIMIT 1",
            params![run_id],
            row_to_routine_run,
        )
        .optional()
        .map_err(sql_err)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_routine_run(
        &self,
        id: &str,
        run_id: Option<&str>,
        finished_at: Option<&str>,
        gate_outcome: Option<&str>,
        notify_outcome: Option<&str>,
        status: Option<&str>,
        result_hash: Option<&str>,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_routine_runs
             SET run_id = COALESCE(?1, run_id),
                 finished_at = COALESCE(?2, finished_at),
                 gate_outcome = COALESCE(?3, gate_outcome),
                 notify_outcome = COALESCE(?4, notify_outcome),
                 status = COALESCE(?5, status),
                 result_hash = COALESCE(?6, result_hash),
                 summary = COALESCE(?7, summary),
                 error = COALESCE(?8, error)
             WHERE id = ?9",
            params![
                run_id,
                finished_at,
                gate_outcome,
                notify_outcome,
                status,
                result_hash,
                summary,
                error,
                id,
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn list_active_routine_runs(&self, routine_id: &str) -> RingResult<Vec<RoutineRunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, routine_id, run_id, triggered_at, finished_at, gate_outcome, notify_outcome, status, result_hash, summary, error
                 FROM ring_routine_runs
                 WHERE routine_id = ?1 AND status IN ('running', 'waiting_approval', 'needs_attention')
                 ORDER BY triggered_at DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![routine_id], row_to_routine_run)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn list_routine_runs(
        &self,
        routine_id: &str,
        limit: usize,
    ) -> RingResult<Vec<RoutineRunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, routine_id, run_id, triggered_at, finished_at, gate_outcome, notify_outcome, status, result_hash, summary, error
                 FROM ring_routine_runs
                 WHERE routine_id = ?1
                 ORDER BY triggered_at DESC, rowid DESC
                 LIMIT ?2",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![routine_id, limit.max(1) as i64], row_to_routine_run)
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn get_thread_capture_state(
        &self,
        user_id: &str,
        thread_id: &str,
    ) -> RingResult<Option<(usize, Option<String>)>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT last_capture_turn, last_capture_at FROM ring_threads WHERE user_id = ?1 AND thread_id = ?2",
            params![user_id, thread_id],
            |row| Ok((row.get::<_, i64>(0)?.max(0) as usize, row.get(1)?)),
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn record_thread_capture(
        &self,
        thread_id: &str,
        last_capture_turn: usize,
        captured_at: &str,
    ) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE ring_threads SET last_capture_turn = ?1, last_capture_at = ?2 WHERE thread_id = ?3",
            params![last_capture_turn as i64, captured_at, thread_id],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn get_thread_owner(&self, thread_id: &str) -> RingResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT user_id FROM ring_threads WHERE thread_id = ?1",
            params![thread_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_distinct_memory_users(&self) -> RingResult<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT DISTINCT user_id FROM ring_memory ORDER BY user_id ASC")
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

    pub fn list_threads_for_capture_sweep(
        &self,
    ) -> RingResult<Vec<(String, String, usize, String)>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT user_id, thread_id, last_capture_turn, updated_at
                 FROM ring_threads
                 ORDER BY updated_at ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?.max(0) as usize,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    fn get_run_user_id_opt(&self, run_id: &str) -> RingResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT user_id FROM ring_runs WHERE run_id = ?1",
            params![run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)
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

    /// Owner-scoped contact update for `PATCH /api/ring/contacts/{id}`.
    /// Returns `false` when the row does not exist or belongs to another
    /// user (no cross-user oracle).
    pub fn update_contact(
        &self,
        user_id: &str,
        id: i64,
        name: &str,
        email: &str,
        role: &str,
        aliases: &str,
    ) -> RingResult<bool> {
        let conn = self.lock()?;
        let email_norm = email.trim().to_ascii_lowercase();
        let aliases_norm = aliases.trim().to_ascii_lowercase();
        let n = conn
            .execute(
                "UPDATE ring_contacts SET name = ?3, email = ?4, role = ?5, aliases = ?6
                 WHERE id = ?1 AND user_id = ?2",
                params![id, user_id, name.trim(), email_norm, role.trim(), aliases_norm],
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

    // ---- Per-user mailbox (Wave 1 mail store) ----
    // Every method is owner-scoped by `user_id`. There is deliberately no
    // admin bypass anywhere in this section: `is_admin` never widens a query.

    pub fn upsert_mail_account(
        &self,
        user_id: &str,
        email_address: &str,
        display_name: &str,
        smtp_username: &str,
        enabled: bool,
    ) -> RingResult<()> {
        let (addr, _) = parse_strict_email_address(email_address)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_mail_accounts (user_id, email_address, display_name, smtp_username, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id) DO UPDATE SET
               email_address = excluded.email_address,
               display_name = excluded.display_name,
               smtp_username = excluded.smtp_username,
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![
                user_id,
                addr,
                display_name.trim(),
                smtp_username.trim(),
                i64::from(enabled),
                now_utc_rfc3339()
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn get_mail_account(&self, user_id: &str) -> RingResult<Option<MailAccountRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT user_id, email_address, display_name, smtp_username, enabled
             FROM ring_mail_accounts WHERE user_id = ?1",
            params![user_id],
            |row| {
                Ok(MailAccountRow {
                    user_id: row.get(0)?,
                    email_address: row.get(1)?,
                    display_name: row.get(2)?,
                    smtp_username: row.get(3)?,
                    enabled: row.get::<_, i64>(4)? != 0,
                })
            },
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn get_mail_account_by_email(
        &self,
        email_address: &str,
    ) -> RingResult<Option<MailAccountRow>> {
        let (addr, _) = parse_strict_email_address(email_address)?;
        let conn = self.lock()?;
        conn.query_row(
            "SELECT user_id, email_address, display_name, smtp_username, enabled
             FROM ring_mail_accounts WHERE email_address = ?1 COLLATE NOCASE",
            params![addr],
            |row| {
                Ok(MailAccountRow {
                    user_id: row.get(0)?,
                    email_address: row.get(1)?,
                    display_name: row.get(2)?,
                    smtp_username: row.get(3)?,
                    enabled: row.get::<_, i64>(4)? != 0,
                })
            },
        )
        .optional()
        .map_err(sql_err)
    }

    pub fn list_mail_accounts(&self) -> RingResult<Vec<MailAccountRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT user_id, email_address, display_name, smtp_username, enabled
                 FROM ring_mail_accounts ORDER BY user_id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MailAccountRow {
                    user_id: row.get(0)?,
                    email_address: row.get(1)?,
                    display_name: row.get(2)?,
                    smtp_username: row.get(3)?,
                    enabled: row.get::<_, i64>(4)? != 0,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_mail_account(&self, user_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM ring_mail_accounts WHERE user_id = ?1",
                params![user_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    /// Server-side sender derivation (anti-spoofing):
    /// - account row exists + disabled → `policy_denied`;
    /// - account row exists + `explicit` From ≠ account address → `policy_denied`;
    /// - account row exists → the account address, always;
    /// - no account row → `fallback` (legacy Mailpit/eval compatibility only).
    pub fn derive_from_address(
        &self,
        user_id: &str,
        explicit: Option<&str>,
        fallback: &str,
    ) -> RingResult<String> {
        match self.get_mail_account(user_id)? {
            Some(account) => {
                if !account.enabled {
                    return Err(RingError::policy_denied(format!(
                        "mail account for '{user_id}' is disabled"
                    )));
                }
                if let Some(exp) = explicit {
                    let (norm, _) = parse_strict_email_address(exp)?;
                    if norm != account.email_address {
                        return Err(RingError::policy_denied(format!(
                            "conflicting From '{norm}': caller '{user_id}' may only send as '{}'",
                            account.email_address
                        )));
                    }
                }
                Ok(account.email_address)
            }
            None => Ok(fallback.trim().to_owned()),
        }
    }

    pub fn put_mail_message(&self, row: &MailMessageRow) -> RingResult<()> {
        let to_json = serde_json::to_string(&row.to).map_err(|e| {
            RingError::internal(format!("failed serializing mail.to: {e}"))
        })?;
        let cc_json = serde_json::to_string(&row.cc).map_err(|e| {
            RingError::internal(format!("failed serializing mail.cc: {e}"))
        })?;
        let att_json = serde_json::to_string(&row.attachments).map_err(|e| {
            RingError::internal(format!("failed serializing mail.attachments: {e}"))
        })?;
        let conn = self.lock()?;
        // Per-owner caps: count + approximate bytes, enforced before insert.
        let (count, bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(length(body_text) + length(subject) + length(to_json) + length(attachments_json)), 0)
                 FROM ring_mail_messages WHERE owner_user_id = ?1",
                params![row.owner_user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql_err)?;
        let new_bytes = (row.body_text.len() + row.subject.len() + to_json.len() + att_json.len()) as i64;
        if count >= MAIL_MAX_MESSAGES_PER_USER as i64
            || bytes + new_bytes > MAIL_MAX_BYTES_PER_USER as i64
        {
            return Err(RingError::new(
                "resource_exhausted",
                format!(
                    "mailbox cap reached for '{}' ({} messages, {} bytes)",
                    row.owner_user_id, count, bytes
                ),
            ));
        }
        conn.execute(
            "INSERT INTO ring_mail_messages
             (msg_id, owner_user_id, folder, from_addr, from_user_id, to_json, cc_json, subject, body_text, attachments_json, in_reply_to, message_id, source, is_read, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.msg_id,
                row.owner_user_id,
                row.folder,
                row.from_addr,
                row.from_user_id,
                to_json,
                cc_json,
                row.subject,
                row.body_text,
                att_json,
                row.in_reply_to,
                row.message_id,
                row.source,
                i64::from(row.is_read),
                row.created_at
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn count_mail_messages(&self, user_id: &str) -> RingResult<usize> {
        let conn = self.lock()?;
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM ring_mail_messages WHERE owner_user_id = ?1",
                params![user_id],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        Ok(n.max(0) as usize)
    }

    pub fn search_mail_messages(
        &self,
        user_id: &str,
        query: &str,
        from_filter: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> RingResult<Vec<MailMessageRow>> {
        let conn = self.lock()?;
        let q = query.trim();
        let from_f = from_filter.unwrap_or("").trim();
        let since_f = since.unwrap_or("").trim();
        let mut stmt = conn
            .prepare(
                "SELECT msg_id, owner_user_id, folder, from_addr, from_user_id, to_json, cc_json, subject, body_text, attachments_json, in_reply_to, message_id, source, is_read, created_at
                 FROM ring_mail_messages
                 WHERE owner_user_id = ?1
                   AND (?2 = '' OR instr(lower(subject), lower(?2)) > 0 OR instr(lower(body_text), lower(?2)) > 0 OR instr(lower(from_addr), lower(?2)) > 0)
                   AND (?3 = '' OR instr(lower(from_addr), lower(?3)) > 0)
                   AND (?4 = '' OR created_at >= ?4)
                 ORDER BY created_at DESC, msg_id DESC
                 LIMIT ?5",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![user_id, q, from_f, since_f, limit.max(1) as i64],
                mail_message_row_from_sqlite,
            )
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    /// Owner-scoped single read. Cross-user ids return `not_found` —
    /// indistinguishable from a nonexistent id (zero existence oracle).
    pub fn get_mail_message(&self, user_id: &str, msg_id: &str) -> RingResult<MailMessageRow> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT msg_id, owner_user_id, folder, from_addr, from_user_id, to_json, cc_json, subject, body_text, attachments_json, in_reply_to, message_id, source, is_read, created_at
             FROM ring_mail_messages WHERE msg_id = ?1 AND owner_user_id = ?2",
            params![msg_id, user_id],
            mail_message_row_from_sqlite,
        )
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| {
            RingError::not_found("not_found", format!("message '{msg_id}' not found"))
        })
    }

    pub fn mark_mail_read(&self, user_id: &str, msg_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE ring_mail_messages SET is_read = 1 WHERE msg_id = ?1 AND owner_user_id = ?2",
                params![msg_id, user_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn upsert_mail_peer(&self, peer: &MailPeerRow) -> RingResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ring_mail_peers (peer_id, name, base_url, cidr, ca_pem_path, tls_fingerprint, domain, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(peer_id) DO UPDATE SET
               name = excluded.name, base_url = excluded.base_url, cidr = excluded.cidr,
               ca_pem_path = excluded.ca_pem_path, tls_fingerprint = excluded.tls_fingerprint,
               domain = excluded.domain, enabled = excluded.enabled",
            params![
                peer.peer_id,
                peer.name,
                peer.base_url,
                peer.cidr,
                peer.ca_pem_path,
                peer.tls_fingerprint,
                peer.domain,
                i64::from(peer.enabled),
                peer.created_at
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn list_mail_peers(&self) -> RingResult<Vec<MailPeerRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT peer_id, name, base_url, cidr, ca_pem_path, tls_fingerprint, domain, enabled, created_at
                 FROM ring_mail_peers ORDER BY peer_id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MailPeerRow {
                    peer_id: row.get(0)?,
                    name: row.get(1)?,
                    base_url: row.get(2)?,
                    cidr: row.get(3)?,
                    ca_pem_path: row.get(4)?,
                    tls_fingerprint: row.get(5)?,
                    domain: row.get(6)?,
                    enabled: row.get::<_, i64>(7)? != 0,
                    created_at: row.get(8)?,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn delete_mail_peer(&self, peer_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "DELETE FROM ring_mail_peers WHERE peer_id = ?1",
                params![peer_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    /// Idempotent enqueue: re-enqueueing the same `idempotency_key` returns
    /// the existing queue id without inserting a duplicate.
    pub fn enqueue_relay(
        &self,
        peer_id: &str,
        sender_user_id: &str,
        envelope_json: &str,
        idempotency_key: &str,
        next_retry_at: &str,
    ) -> RingResult<String> {
        let conn = self.lock()?;
        let queue_id = generate_prefixed_id("mrq_", 12);
        conn.execute(
            "INSERT INTO ring_mail_relay_queue (queue_id, peer_id, sender_user_id, envelope_json, idempotency_key, attempts, next_retry_at, last_error, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, NULL, 'queued', ?7)
             ON CONFLICT(idempotency_key) DO NOTHING",
            params![
                queue_id,
                peer_id,
                sender_user_id,
                envelope_json,
                idempotency_key,
                next_retry_at,
                now_utc_rfc3339()
            ],
        )
        .map_err(sql_err)?;
        let existing: String = conn
            .query_row(
                "SELECT queue_id FROM ring_mail_relay_queue WHERE idempotency_key = ?1",
                params![idempotency_key],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        Ok(existing)
    }

    pub fn due_relays(&self, now: &str, limit: usize) -> RingResult<Vec<RelayQueueRow>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT queue_id, peer_id, sender_user_id, envelope_json, idempotency_key, attempts, next_retry_at, last_error, state, created_at
                 FROM ring_mail_relay_queue
                 WHERE state = 'queued' AND next_retry_at <= ?1
                 ORDER BY next_retry_at ASC, created_at ASC
                 LIMIT ?2",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![now, limit.max(1) as i64], |row| {
                Ok(RelayQueueRow {
                    queue_id: row.get(0)?,
                    peer_id: row.get(1)?,
                    sender_user_id: row.get(2)?,
                    envelope_json: row.get(3)?,
                    idempotency_key: row.get(4)?,
                    attempts: row.get::<_, i64>(5)?,
                    next_retry_at: row.get(6)?,
                    last_error: row.get(7)?,
                    state: row.get(8)?,
                    created_at: row.get(9)?,
                })
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(sql_err)?);
        }
        Ok(out)
    }

    pub fn mark_relay_delivered(&self, queue_id: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE ring_mail_relay_queue SET state = 'delivered' WHERE queue_id = ?1",
                params![queue_id],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    pub fn mark_relay_failed(
        &self,
        queue_id: &str,
        error: &str,
        next_retry_at: &str,
    ) -> RingResult<bool> {
        let conn = self.lock()?;
        let n = conn
            .execute(
                "UPDATE ring_mail_relay_queue SET state = 'queued', attempts = attempts + 1, last_error = ?2, next_retry_at = ?3 WHERE queue_id = ?1",
                params![queue_id, error, next_retry_at],
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    /// Records a peer-relay nonce. Returns `true` when newly recorded,
    /// `false` when this `(key_id, nonce)` was already seen (replay).
    pub fn record_mail_nonce(&self, key_id: &str, nonce: &str, seen_at: &str) -> RingResult<bool> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO ring_mail_nonces (key_id, nonce, seen_at) VALUES (?1, ?2, ?3)",
            params![key_id, nonce, seen_at],
        )
        .map_err(sql_err)?;
        Ok(conn.changes() > 0)
    }

    /// Deletes nonces older than `older_than`, then trims to the newest
    /// `max_rows` rows. Returns total rows removed.
    pub fn prune_mail_nonces(&self, older_than: &str, max_rows: usize) -> RingResult<usize> {
        let conn = self.lock()?;
        let mut removed = conn
            .execute(
                "DELETE FROM ring_mail_nonces WHERE seen_at < ?1",
                params![older_than],
            )
            .map_err(sql_err)?;
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM ring_mail_nonces", [], |r| r.get(0))
            .map_err(sql_err)?;
        let excess = total - max_rows as i64;
        if excess > 0 {
            removed += conn
                .execute(
                    "DELETE FROM ring_mail_nonces WHERE rowid IN (
                       SELECT rowid FROM ring_mail_nonces ORDER BY seen_at ASC, rowid ASC LIMIT ?1
                     )",
                    params![excess],
                )
                .map_err(sql_err)?;
        }
        Ok(removed)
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
        self.list_threads_filtered(user_id, limit, None, None)
    }

    pub fn list_threads_filtered(
        &self,
        user_id: &str,
        limit: usize,
        q: Option<&str>,
        archived: Option<bool>,
    ) -> RingResult<Vec<RingThreadSummary>> {
        let conn = self.lock()?;
        let cap = limit.clamp(1, 100) as i64;
        let mut sql = String::from(
            "SELECT t.thread_id, t.user_id, t.title, t.compacted_summary, t.created_at, t.updated_at,
                    (SELECT r.run_id FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status IN ('running', 'waiting_approval') ORDER BY r.turn_index DESC, r.rowid DESC LIMIT 1) AS active_run_id,
                    EXISTS(SELECT 1 FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status = 'waiting_approval') AS waiting_approval,
                    (SELECT COUNT(*) FROM ring_runs r WHERE r.thread_id = t.thread_id) AS run_count,
                    t.pinned, t.archived
             FROM ring_threads t
             WHERE t.user_id = ?1",
        );
        if archived.is_some() {
            sql.push_str(" AND t.archived = ?");
        }
        let like: Option<String> = q
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut esc = String::with_capacity(s.len() + 2);
                for c in s.chars() {
                    if matches!(c, '\\' | '%' | '_') {
                        esc.push('\\');
                    }
                    esc.push(c);
                }
                format!("%{}%", esc.to_lowercase())
            });
        if like.is_some() {
            sql.push_str(
                " AND (LOWER(t.title) LIKE ? ESCAPE '\\' OR LOWER(t.compacted_summary) LIKE ? ESCAPE '\\' \
                 OR EXISTS(SELECT 1 FROM ring_runs r WHERE r.thread_id = t.thread_id \
                 AND (LOWER(r.prompt) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(r.summary, '')) LIKE ? ESCAPE '\\')))",
            );
        }
        sql.push_str(" ORDER BY t.pinned DESC, t.updated_at DESC, t.rowid DESC LIMIT ?");
        let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
        let archived_i: Option<i64> = archived.map(i64::from);
        let rows = match (&like, archived_i) {
            (Some(pat), Some(a)) => stmt
                .query_map(params![user_id, a, pat, pat, pat, pat, cap], row_to_thread_summary),
            (Some(pat), None) => stmt.query_map(
                params![user_id, pat, pat, pat, pat, cap],
                row_to_thread_summary,
            ),
            (None, Some(a)) => {
                stmt.query_map(params![user_id, a, cap], row_to_thread_summary)
            }
            (None, None) => stmt.query_map(params![user_id, cap], row_to_thread_summary),
        }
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
                        (SELECT COUNT(*) FROM ring_runs r WHERE r.thread_id = t.thread_id) AS run_count,
                        t.pinned, t.archived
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

    pub fn patch_thread(
        &self,
        user_id: &str,
        thread_id: &str,
        title: Option<&str>,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> RingResult<Option<RingThreadSummary>> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let owner: Option<String> = tx
            .query_row(
                "SELECT user_id FROM ring_threads WHERE thread_id = ?1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match owner {
            Some(ref o) if o == user_id => {}
            _ => return Ok(None),
        }
        let trimmed_title: Option<String> = match title {
            Some(t) => {
                let trimmed = t.trim();
                if trimmed.is_empty() || trimmed.chars().count() > 120 {
                    return Err(RingError::invalid_input(
                        "thread title must be 1..=120 chars",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        if trimmed_title.is_none() && pinned.is_none() && archived.is_none() {
            return Err(RingError::invalid_input(
                "nothing to patch: provide title, pinned, or archived",
            ));
        }
        let now = now_utc_rfc3339();
        if let Some(t) = trimmed_title.as_deref() {
            tx.execute(
                "UPDATE ring_threads SET title = ?1 WHERE thread_id = ?2",
                params![t, thread_id],
            )
            .map_err(sql_err)?;
        }
        if let Some(p) = pinned {
            tx.execute(
                "UPDATE ring_threads SET pinned = ?1 WHERE thread_id = ?2",
                params![i64::from(p), thread_id],
            )
            .map_err(sql_err)?;
        }
        if let Some(a) = archived {
            tx.execute(
                "UPDATE ring_threads SET archived = ?1 WHERE thread_id = ?2",
                params![i64::from(a), thread_id],
            )
            .map_err(sql_err)?;
        }
        tx.execute(
            "UPDATE ring_threads SET updated_at = ?1 WHERE thread_id = ?2",
            params![now, thread_id],
        )
        .map_err(sql_err)?;
        let summary = tx
            .query_row(
                "SELECT t.thread_id, t.user_id, t.title, t.compacted_summary, t.created_at, t.updated_at,
                        (SELECT r.run_id FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status IN ('running', 'waiting_approval') ORDER BY r.turn_index DESC, r.rowid DESC LIMIT 1) AS active_run_id,
                        EXISTS(SELECT 1 FROM ring_runs r WHERE r.thread_id = t.thread_id AND r.status = 'waiting_approval') AS waiting_approval,
                        (SELECT COUNT(*) FROM ring_runs r WHERE r.thread_id = t.thread_id) AS run_count,
                        t.pinned, t.archived
                 FROM ring_threads t
                 WHERE t.thread_id = ?1",
                params![thread_id],
                row_to_thread_summary,
            )
            .optional()
            .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(summary)
    }

    pub fn delete_thread(&self, user_id: &str, thread_id: &str) -> RingResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let owner: Option<String> = tx
            .query_row(
                "SELECT user_id FROM ring_threads WHERE thread_id = ?1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match owner {
            Some(ref o) if o == user_id => {}
            _ => return Ok(false),
        }
        let active_run: Option<String> = tx
            .query_row(
                "SELECT run_id FROM ring_runs
                 WHERE thread_id = ?1 AND status IN ('running', 'waiting_approval', 'queued', 'awaiting_approval')
                 ORDER BY turn_index DESC, rowid DESC LIMIT 1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if let Some(active_run_id) = active_run {
            return Err(RingError::new(
                "run_active",
                format!("thread has an active run; stop it first ({active_run_id})"),
            ));
        }
        let open_approval: Option<String> = tx
            .query_row(
                "SELECT card_id FROM ring_cards
                 WHERE thread_id = ?1 AND status = 'pending' AND approval_id IS NOT NULL
                 LIMIT 1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if open_approval.is_some() {
            return Err(RingError::new(
                "run_active",
                "thread has an active run; stop it first",
            ));
        }
        // Keep ring_journal, ring_journal_ops, and ring_drafts intact so undo history
        // and unsent email drafts outlive thread deletion.
        // ring_events cascades from ring_runs, deleted explicitly for clarity.
        tx.execute(
            "DELETE FROM ring_events WHERE run_id IN (SELECT run_id FROM ring_runs WHERE thread_id = ?1)",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM ring_runs WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM ring_thread_docs WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM ring_cards WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM ring_inbox WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "UPDATE ring_routines SET thread_id = NULL WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "DELETE FROM ring_threads WHERE thread_id = ?1",
            params![thread_id],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(true)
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
               tainted = (ring_thread_docs.tainted OR excluded.tainted)",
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
        self.list_memory_rows_with_taint_for_bot(user_id, None, limit)
    }

    pub fn list_memory_rows_with_taint_for_bot(
        &self,
        user_id: &str,
        bot_id: Option<&str>,
        limit: usize,
    ) -> RingResult<Vec<(String, String, String, bool)>> {
        let norm_bot = normalize_opt_bot_id(bot_id);
        let now = now_utc_rfc3339();
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT kind, key, value, tainted FROM ring_memory
                 WHERE user_id = ?1
                   AND (bot_id IS NULL OR (?2 IS NOT NULL AND bot_id = ?2))
                   AND (expires_at IS NULL OR expires_at > ?3)
                 ORDER BY CASE WHEN bot_id = ?2 THEN 0 ELSE 1 END, updated_at DESC, id DESC
                 LIMIT ?4",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![user_id, norm_bot, now, limit as i64], |row| {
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
    let pinned_i: i64 = row.get(9)?;
    let archived_i: i64 = row.get(10)?;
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
        pinned: pinned_i != 0,
        archived: archived_i != 0,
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

/// Hard per-owner mailbox caps enforced in `put_mail_message`.
pub const MAIL_MAX_MESSAGES_PER_USER: usize = 2_000;
pub const MAIL_MAX_BYTES_PER_USER: usize = 50 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailAccountRow {
    pub user_id: String,
    pub email_address: String,
    pub display_name: String,
    pub smtp_username: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MailMessageRow {
    pub msg_id: String,
    pub owner_user_id: String,
    pub folder: String,
    pub from_addr: String,
    pub from_user_id: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub attachments: Vec<EmailAttachmentMeta>,
    pub in_reply_to: Option<String>,
    pub message_id: String,
    pub source: String,
    pub is_read: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailPeerRow {
    pub peer_id: String,
    pub name: String,
    pub base_url: String,
    pub cidr: String,
    pub ca_pem_path: String,
    pub tls_fingerprint: String,
    pub domain: String,
    pub enabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayQueueRow {
    pub queue_id: String,
    pub peer_id: String,
    pub sender_user_id: String,
    pub envelope_json: String,
    pub idempotency_key: String,
    pub attempts: i64,
    pub next_retry_at: String,
    pub last_error: Option<String>,
    pub state: String,
    pub created_at: String,
}

fn mail_message_row_from_sqlite(row: &rusqlite::Row<'_>) -> rusqlite::Result<MailMessageRow> {
    let to_json: String = row.get(5)?;
    let cc_json: String = row.get(6)?;
    let att_json: String = row.get(9)?;
    Ok(MailMessageRow {
        msg_id: row.get(0)?,
        owner_user_id: row.get(1)?,
        folder: row.get(2)?,
        from_addr: row.get(3)?,
        from_user_id: row.get(4)?,
        to: serde_json::from_str(&to_json).unwrap_or_default(),
        cc: serde_json::from_str(&cc_json).unwrap_or_default(),
        subject: row.get(7)?,
        body_text: row.get(8)?,
        attachments: serde_json::from_str(&att_json).unwrap_or_default(),
        in_reply_to: row.get(10)?,
        message_id: row.get(11)?,
        source: row.get(12)?,
        is_read: row.get::<_, i64>(13)? != 0,
        created_at: row.get(14)?,
    })
}

/// Built-in per-user mailbox backend over `RingStore`: implements both mail
/// traits with strict owner ACLs (every query is `owner_user_id = caller`;
/// `is_admin` never widens access). Local-domain recipients must have an
/// account — unknown local recipients reject the whole send with zero
/// partial writes (no catch-all). External-domain recipients get only the
/// sender's `sent` copy here; SMTP relay remains the daemon transport's job.
pub struct LocalMailboxBackend {
    store: Arc<RingStore>,
    local_domains: Vec<String>,
}

impl LocalMailboxBackend {
    pub fn new(store: Arc<RingStore>) -> Self {
        Self::with_local_domains(store, vec!["maos.local".to_owned()])
    }

    pub fn with_local_domains(store: Arc<RingStore>, local_domains: Vec<String>) -> Self {
        Self {
            store,
            local_domains: local_domains
                .into_iter()
                .map(|d| d.trim().to_ascii_lowercase())
                .filter(|d| !d.is_empty())
                .collect(),
        }
    }

    fn validate_caller(caller: &MailCaller) -> RingResult<()> {
        if caller.user_id.trim().is_empty() {
            return Err(RingError::invalid_input("caller user_id must not be empty"));
        }
        Ok(())
    }
}

impl MailTransport for LocalMailboxBackend {
    fn smtp_host(&self) -> &str {
        "local"
    }

    fn check_credentials(&self, caller: &MailCaller) -> RingResult<()> {
        Self::validate_caller(caller)?;
        if let Some(account) = self.store.get_mail_account(&caller.user_id)? {
            if !account.enabled {
                return Err(RingError::new(
                    "mail_unavailable",
                    format!("mail account for '{}' is disabled", caller.user_id),
                ));
            }
        }
        Ok(())
    }

    fn send<'a>(
        &'a self,
        caller: &'a MailCaller,
        msg: &'a OutgoingMail,
    ) -> MailFuture<'a, String> {
        Box::pin(async move {
            Self::validate_caller(caller)?;
            let (from_bare, to_bare, cc_bare, subject_clean) =
                sanitize_or_validate_inbound_headers(&msg.from, &msg.to, &msg.cc, &msg.subject)?;
            // Server-derived sender authority (conflict → policy_denied;
            // no account row → caller's From preserved for legacy paths).
            let derived_from = self
                .store
                .derive_from_address(&caller.user_id, Some(&from_bare), &from_bare)?;
            let sender_account = self.store.get_mail_account(&caller.user_id)?;
            let from_user_id = sender_account
                .as_ref()
                .map(|_| caller.user_id.clone());

            // Resolve every recipient and plan inserts BEFORE writing, so an
            // unknown local recipient rejects with zero partial writes.
            let mut inbox_owners: Vec<String> = Vec::new();
            let mut self_delivery = false;
            for addr in to_bare.iter().chain(cc_bare.iter()) {
                let domain = addr.rsplit('@').next().unwrap_or("");
                if self.local_domains.iter().any(|d| d == domain) {
                    let account = self.store.get_mail_account_by_email(addr)?.ok_or_else(|| {
                        RingError::new(
                            "mail_policy",
                            format!("unknown local recipient '{addr}'"),
                        )
                    })?;
                    if account.user_id == caller.user_id {
                        self_delivery = true;
                    } else if !inbox_owners.contains(&account.user_id) {
                        inbox_owners.push(account.user_id.clone());
                    }
                }
            }

            let created_at = now_utc_rfc3339();
            let rfc_message_id = format!("<{}@maos.local>", generate_prefixed_id("", 32));
            let make_row = |owner: &str, folder: &str| MailMessageRow {
                msg_id: generate_prefixed_id("lm_", 12),
                owner_user_id: owner.to_owned(),
                folder: folder.to_owned(),
                from_addr: derived_from.clone(),
                from_user_id: from_user_id.clone(),
                to: to_bare.clone(),
                cc: cc_bare.clone(),
                subject: subject_clean.clone(),
                body_text: msg.body.clone(),
                attachments: msg.attachments.clone(),
                in_reply_to: msg.in_reply_to.clone(),
                message_id: rfc_message_id.clone(),
                source: "local".to_owned(),
                is_read: false,
                created_at: created_at.clone(),
            };

            if self_delivery {
                // Exactly one copy: the inbox row IS the sent record.
                self.store.put_mail_message(&make_row(&caller.user_id, "inbox"))?;
            } else {
                self.store.put_mail_message(&make_row(&caller.user_id, "sent"))?;
                for owner in &inbox_owners {
                    self.store.put_mail_message(&make_row(owner, "inbox"))?;
                }
            }
            Ok(rfc_message_id)
        })
    }
}

impl MailReader for LocalMailboxBackend {
    fn search<'a>(
        &'a self,
        caller: &'a MailCaller,
        query: &'a MailSearchQuery,
    ) -> MailFuture<'a, Vec<MailSearchItem>> {
        Box::pin(async move {
            Self::validate_caller(caller)?;
            let rows = self.store.search_mail_messages(
                &caller.user_id,
                &query.query,
                query.from.as_deref(),
                query.since.as_deref(),
                query.limit.clamp(1, 100),
            )?;
            Ok(rows
                .into_iter()
                .map(|row| MailSearchItem {
                    snippet: row.body_text.chars().take(80).collect(),
                    has_attachments: !row.attachments.is_empty(),
                    backend_id: row.msg_id,
                    from: row.from_addr,
                    to: row.to,
                    subject: row.subject,
                    date: row.created_at,
                })
                .collect())
        })
    }

    fn read<'a>(
        &'a self,
        caller: &'a MailCaller,
        backend_id: &'a str,
    ) -> MailFuture<'a, MailMessage> {
        Box::pin(async move {
            Self::validate_caller(caller)?;
            let row = self.store.get_mail_message(&caller.user_id, backend_id)?;
            Ok(MailMessage {
                backend_id: row.msg_id,
                from: row.from_addr,
                to: row.to,
                cc: row.cc,
                subject: row.subject,
                date: row.created_at,
                body_text: Some(row.body_text),
                body_html: None,
                attachments: row
                    .attachments
                    .into_iter()
                    .map(|a| crate::ring::mail::MailAttachmentInfo {
                        name: a.name,
                        size: a.size,
                    })
                    .collect(),
            })
        })
    }
}

fn sql_err(err: rusqlite::Error) -> RingError {
    RingError::internal(format!("sqlite error: {err}"))
}

fn memory_char_len(key: &str, value: &str) -> usize {
    key.chars().count() + value.chars().count()
}

fn validate_inclusion(raw: &str) -> RingResult<&'static str> {
    match raw.trim() {
        "always" => Ok("always"),
        "relevant" => Ok("relevant"),
        other => Err(RingError::invalid_input(format!(
            "invalid inclusion mode '{other}' (expected 'always' or 'relevant')"
        ))),
    }
}

fn normalize_opt_bot_id(bot_id: Option<&str>) -> Option<String> {
    bot_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn migrate_ring_memory_scope_constraint(conn: &mut Connection) -> RingResult<()> {
    let sql_opt: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'ring_memory'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    let Some(ddl) = sql_opt else {
        return Ok(());
    };
    if ddl.contains("UNIQUE (user_id, kind, key)") {
        let tx = conn.transaction().map_err(sql_err)?;
        tx.execute_batch(
            "CREATE TABLE ring_memory_cw05 (
               id            INTEGER PRIMARY KEY AUTOINCREMENT,
               user_id       TEXT NOT NULL,
               bot_id        TEXT,
               kind          TEXT NOT NULL,
               key           TEXT NOT NULL,
               value         TEXT NOT NULL,
               inclusion     TEXT NOT NULL DEFAULT 'relevant',
               expires_at    TEXT,
               source_run_id TEXT,
               tainted       INTEGER NOT NULL DEFAULT 0,
               created_at    TEXT NOT NULL,
               updated_at    TEXT NOT NULL
             );
             INSERT INTO ring_memory_cw05 (id, user_id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, tainted, created_at, updated_at)
             SELECT id, user_id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, tainted, created_at, updated_at FROM ring_memory;
             DROP TABLE ring_memory;
             ALTER TABLE ring_memory_cw05 RENAME TO ring_memory;",
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
    }
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_ring_memory_scoped_key
         ON ring_memory(user_id, COALESCE(bot_id, ''), kind, key);",
    )
    .map_err(sql_err)?;
    Ok(())
}

fn backfill_memory_fts_tx(tx: &Transaction<'_>) -> RingResult<()> {
    let mut rows = Vec::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT m.id, m.user_id, COALESCE(m.bot_id, ''), m.kind, m.key, m.value
                 FROM ring_memory m
                 WHERE m.tainted = 0
                   AND NOT EXISTS (SELECT 1 FROM ring_memory_fts f WHERE f.mem_id = m.id)",
            )
            .map_err(sql_err)?;
        let mapped = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(sql_err)?;
        for r in mapped {
            rows.push(r.map_err(sql_err)?);
        }
    }
    for (id, uid, bid, kind, key, val) in rows {
        let fts_text = format!("{kind} {key} {val}");
        tx.execute(
            "INSERT INTO ring_memory_fts (mem_id, user_id, bot_id, text) VALUES (?1, ?2, ?3, ?4)",
            params![id, uid, bid, fts_text],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sync_memory_fts_tx(
    tx: &Transaction<'_>,
    id: i64,
    user_id: &str,
    bot_id: Option<&str>,
    kind: &str,
    key: &str,
    value: &str,
    tainted: bool,
) -> RingResult<()> {
    tx.execute("DELETE FROM ring_memory_fts WHERE mem_id = ?1", params![id])
        .map_err(sql_err)?;
    if !tainted {
        let fts_text = format!("{kind} {key} {value}");
        tx.execute(
            "INSERT INTO ring_memory_fts (mem_id, user_id, bot_id, text) VALUES (?1, ?2, ?3, ?4)",
            params![id, user_id, bot_id.unwrap_or(""), fts_text],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

fn sum_memory_chars_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    bot_id: Option<&str>,
    exclude_id: Option<i64>,
) -> RingResult<usize> {
    let mut stmt = tx
        .prepare(
            "SELECT id, key, value FROM ring_memory
             WHERE user_id = ?1 AND tainted = 0 AND COALESCE(bot_id, '') = COALESCE(?2, '')",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![user_id, bot_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sql_err)?;
    let mut total = 0usize;
    for r in rows {
        let (id, k, v) = r.map_err(sql_err)?;
        if exclude_id != Some(id) {
            total += memory_char_len(&k, &v);
        }
    }
    Ok(total)
}

fn sum_profile_chars_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    exclude_id: Option<i64>,
) -> RingResult<usize> {
    let mut stmt = tx
        .prepare("SELECT id, key, value FROM ring_profile WHERE user_id = ?1 AND tainted = 0")
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![user_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sql_err)?;
    let mut total = 0usize;
    for r in rows {
        let (id, k, v) = r.map_err(sql_err)?;
        if exclude_id != Some(id) {
            total += memory_char_len(&k, &v);
        }
    }
    Ok(total)
}

struct UpsertMemoryTxOut {
    item_id: i64,
    item: MemoryItem,
    journal_id: String,
}

#[allow(clippy::too_many_arguments)]
fn upsert_memory_row_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    bot_id: Option<&str>,
    kind: &str,
    key: &str,
    value: &str,
    inclusion: &str,
    expires_at: Option<&str>,
    source_run_id: Option<&str>,
    tainted: bool,
    cap_chars: usize,
) -> RingResult<UpsertMemoryTxOut> {
    let prev: Option<(MemoryItem, bool)> = tx
        .query_row(
            "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
             FROM ring_memory
             WHERE user_id = ?1 AND COALESCE(bot_id, '') = COALESCE(?2, '') AND kind = ?3 AND key = ?4",
            params![user_id, bot_id, kind, key],
            |row| Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0)),
        )
        .optional()
        .map_err(sql_err)?;

    if !tainted {
        let exclude = prev.as_ref().map(|(m, _)| m.id);
        let used = sum_memory_chars_tx(tx, user_id, bot_id, exclude)?;
        let item_len = memory_char_len(key, value);
        if used + item_len > cap_chars {
            return Err(RingError::new(
                "memory_full",
                format!(
                    "coworker memory limit reached ({}/{cap_chars} chars)",
                    used + item_len
                ),
            ));
        }
    }

    let now = now_utc_rfc3339();
    let tainted_i = i64::from(tainted);
    let (item_id, op, before_json) = if let Some((old, old_tainted)) = prev {
        let snap = memory_snapshot_json(user_id, &old, old_tainted);
        tx.execute(
            "UPDATE ring_memory
             SET value = ?1, inclusion = ?2, expires_at = ?3, source_run_id = COALESCE(?4, source_run_id), tainted = ?5, updated_at = ?6
             WHERE id = ?7",
            params![value, inclusion, expires_at, source_run_id, tainted_i, &now, old.id],
        )
        .map_err(sql_err)?;
        (old.id, "update", Some(snap))
    } else {
        tx.execute(
            "INSERT INTO ring_memory (user_id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, tainted, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                user_id,
                bot_id,
                kind,
                key,
                value,
                inclusion,
                expires_at,
                source_run_id,
                tainted_i,
                &now
            ],
        )
        .map_err(sql_err)?;
        (tx.last_insert_rowid(), "add", None)
    };

    sync_memory_fts_tx(tx, item_id, user_id, bot_id, kind, key, value, tainted)?;

    let item = tx
        .query_row(
            "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at
             FROM ring_memory WHERE id = ?1",
            params![item_id],
            row_to_memory_item,
        )
        .map_err(sql_err)?;
    let after_json = memory_snapshot_json(user_id, &item, tainted);
    let journal_id = insert_memory_journal_tx(
        tx,
        user_id,
        bot_id,
        op,
        "memory",
        key,
        before_json.as_deref(),
        Some(&after_json),
        source_run_id,
        tainted,
        &now,
    )?;

    Ok(UpsertMemoryTxOut {
        item_id,
        item,
        journal_id,
    })
}

#[allow(clippy::too_many_arguments)]
fn upsert_profile_v2_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    category: &str,
    key: &str,
    value: &str,
    source_run_id: &str,
    confidence: f64,
    tainted: bool,
    cap_chars: usize,
) -> RingResult<MemoryV2WriteResult> {
    let prev: Option<ProfileEntry> = tx
        .query_row(
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE user_id = ?1 AND category = ?2 AND key = ?3",
            params![user_id, category, key],
            row_to_profile,
        )
        .optional()
        .map_err(sql_err)?;
    let exclude = prev.as_ref().map(|p| p.id);
    let used = sum_profile_chars_tx(tx, user_id, exclude)?;
    let item_len = memory_char_len(key, value);
    if used + item_len > cap_chars {
        return Err(RingError::new(
            "memory_full",
            format!(
                "about_me memory limit reached ({}/{cap_chars} chars)",
                used + item_len
            ),
        ));
    }

    let now = now_utc_rfc3339();
    let tainted_i = i64::from(tainted);
    let (op, before_json) = if let Some(ref old) = prev {
        (
            "update",
            Some(serde_json::to_string(old).map_err(|e| RingError::internal(e.to_string()))?),
        )
    } else {
        ("add", None)
    };
    tx.execute(
        "INSERT INTO ring_profile (user_id, category, key, value, source_run_id, confidence, tainted, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(user_id, category, key) DO UPDATE SET
           value = excluded.value,
           source_run_id = excluded.source_run_id,
           confidence = excluded.confidence,
           tainted = excluded.tainted,
           updated_at = excluded.updated_at",
        params![user_id, category, key, value, source_run_id, confidence, tainted_i, &now],
    )
    .map_err(sql_err)?;
    let entry = tx
        .query_row(
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE user_id = ?1 AND category = ?2 AND key = ?3",
            params![user_id, category, key],
            row_to_profile,
        )
        .map_err(sql_err)?;
    let after_json =
        serde_json::to_string(&entry).map_err(|e| RingError::internal(e.to_string()))?;
    let journal_id = insert_memory_journal_tx(
        tx,
        user_id,
        None,
        op,
        "profile",
        key,
        before_json.as_deref(),
        Some(&after_json),
        (!source_run_id.is_empty()).then_some(source_run_id),
        tainted,
        &now,
    )?;
    Ok(MemoryV2WriteResult {
        item: serde_json::to_value(&entry)
            .map_err(|e| RingError::internal(format!("serialize profile item: {e}")))?,
        journal_id,
    })
}

fn delete_memory_row_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    id: i64,
) -> RingResult<Option<String>> {
    let existing: Option<(MemoryItem, bool)> = tx
        .query_row(
            "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
             FROM ring_memory WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
            |row| Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0)),
        )
        .optional()
        .map_err(sql_err)?;
    let Some((item, tainted)) = existing else {
        return Ok(None);
    };
    let before_json = memory_snapshot_json(user_id, &item, tainted);
    tx.execute(
        "DELETE FROM ring_memory WHERE id = ?1 AND user_id = ?2",
        params![id, user_id],
    )
    .map_err(sql_err)?;
    tx.execute("DELETE FROM ring_memory_fts WHERE mem_id = ?1", params![id])
        .map_err(sql_err)?;
    let now = now_utc_rfc3339();
    let jid = insert_memory_journal_tx(
        tx,
        user_id,
        item.bot_id.as_deref(),
        "delete",
        "memory",
        &item.key,
        Some(&before_json),
        None,
        item.source_run_id.as_deref(),
        tainted,
        &now,
    )?;
    Ok(Some(jid))
}

fn delete_profile_row_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    id: i64,
) -> RingResult<Option<String>> {
    let existing: Option<ProfileEntry> = tx
        .query_row(
            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
             FROM ring_profile WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
            row_to_profile,
        )
        .optional()
        .map_err(sql_err)?;
    let Some(entry) = existing else {
        return Ok(None);
    };
    let before_json =
        serde_json::to_string(&entry).map_err(|e| RingError::internal(e.to_string()))?;
    tx.execute(
        "DELETE FROM ring_profile WHERE id = ?1 AND user_id = ?2",
        params![id, user_id],
    )
    .map_err(sql_err)?;
    let now = now_utc_rfc3339();
    let jid = insert_memory_journal_tx(
        tx,
        user_id,
        None,
        "delete",
        "profile",
        &entry.key,
        Some(&before_json),
        None,
        (!entry.source_run_id.is_empty()).then_some(entry.source_run_id.as_str()),
        entry.tainted,
        &now,
    )?;
    Ok(Some(jid))
}

#[allow(clippy::too_many_arguments)]
fn insert_memory_journal_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    bot_id: Option<&str>,
    op: &str,
    target_kind: &str,
    item_key: &str,
    before_json: Option<&str>,
    after_json: Option<&str>,
    source_run_id: Option<&str>,
    tainted: bool,
    created_at: &str,
) -> RingResult<String> {
    let journal_id = generate_prefixed_id("mj_", 12);
    tx.execute(
        "INSERT INTO ring_memory_journal (journal_id, user_id, bot_id, op, target_kind, item_key, before_json, after_json, source_run_id, tainted, undone, created_at, undone_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, NULL)",
        params![
            &journal_id,
            user_id,
            bot_id,
            op,
            target_kind,
            item_key,
            before_json,
            after_json,
            source_run_id,
            i64::from(tainted),
            created_at,
        ],
    )
    .map_err(sql_err)?;
    Ok(journal_id)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MemoryRowSnapshot {
    id: i64,
    user_id: String,
    bot_id: Option<String>,
    kind: String,
    key: String,
    value: String,
    inclusion: String,
    expires_at: Option<String>,
    source_run_id: Option<String>,
    tainted: bool,
    updated_at: String,
}

fn build_memory_snapshot(user_id: &str, item: &MemoryItem, tainted: bool) -> MemoryRowSnapshot {
    MemoryRowSnapshot {
        id: item.id,
        user_id: user_id.to_owned(),
        bot_id: item.bot_id.clone(),
        kind: item.kind.clone(),
        key: item.key.clone(),
        value: item.value.clone(),
        inclusion: item.inclusion.clone(),
        expires_at: item.expires_at.clone(),
        source_run_id: item.source_run_id.clone(),
        tainted,
        updated_at: item.updated_at.clone(),
    }
}

fn memory_snapshot_json(user_id: &str, item: &MemoryItem, tainted: bool) -> String {
    let snap = build_memory_snapshot(user_id, item, tainted);
    serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned())
}

fn memory_row_matches_snapshot(tx: &Transaction<'_>, snap: &MemoryRowSnapshot) -> RingResult<bool> {
    let cur: Option<(MemoryItem, bool)> = tx
        .query_row(
            "SELECT id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, updated_at, tainted
             FROM ring_memory WHERE id = ?1 AND user_id = ?2",
            params![snap.id, &snap.user_id],
            |row| Ok((row_to_memory_item(row)?, row.get::<_, i64>(9)? != 0)),
        )
        .optional()
        .map_err(sql_err)?;
    let Some((cur_item, cur_tainted)) = cur else {
        return Ok(false);
    };
    Ok(cur_item.bot_id == snap.bot_id
        && cur_item.kind == snap.kind
        && cur_item.key == snap.key
        && cur_item.value == snap.value
        && cur_item.inclusion == snap.inclusion
        && cur_item.expires_at == snap.expires_at
        && cur_tainted == snap.tainted
        && cur_item.updated_at == snap.updated_at)
}

fn memory_row_conflicts_for_restore(
    tx: &Transaction<'_>,
    snap: &MemoryRowSnapshot,
) -> RingResult<bool> {
    let exists_id: Option<i64> = tx
        .query_row(
            "SELECT id FROM ring_memory WHERE id = ?1",
            params![snap.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    if exists_id.is_some() {
        return Ok(true);
    }
    let exists_key: Option<i64> = tx
        .query_row(
            "SELECT id FROM ring_memory
             WHERE user_id = ?1 AND COALESCE(bot_id, '') = COALESCE(?2, '') AND kind = ?3 AND key = ?4",
            params![&snap.user_id, snap.bot_id.as_deref(), &snap.kind, &snap.key],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(exists_key.is_some())
}

fn has_newer_active_journal_for_item(
    tx: &Transaction<'_>,
    entry: &MemoryJournalEntry,
) -> RingResult<bool> {
    let newer: Option<i64> = if entry.op == "clear" {
        tx.query_row(
            "SELECT id FROM ring_memory_journal
             WHERE user_id = ?1
               AND target_kind = ?2
               AND (?3 IS NULL OR bot_id IS NULL OR bot_id = ?3)
               AND id > ?4
               AND undone = 0
               AND op != 'undo'
             LIMIT 1",
            params![
                &entry.user_id,
                &entry.target_kind,
                entry.bot_id.as_deref(),
                entry.id,
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?
    } else {
        tx.query_row(
            "SELECT id FROM ring_memory_journal
             WHERE user_id = ?1
               AND target_kind = ?2
               AND (
                 COALESCE(bot_id, '') = COALESCE(?3, '')
                 OR (item_key = '*' AND (?3 IS NULL OR bot_id IS NULL OR bot_id = ?3))
               )
               AND (item_key = ?4 OR item_key = '*')
               AND id > ?5
               AND undone = 0
               AND op != 'undo'
             LIMIT 1",
            params![
                &entry.user_id,
                &entry.target_kind,
                entry.bot_id.as_deref(),
                &entry.item_key,
                entry.id,
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?
    };
    Ok(newer.is_some())
}

fn replay_memory_journal_undo_tx(
    tx: &Transaction<'_>,
    entry: &MemoryJournalEntry,
) -> RingResult<()> {
    if has_newer_active_journal_for_item(tx, entry)? {
        return Err(RingError::new(
            "not_undoable",
            format!(
                "memory journal '{}' is superseded by a newer change",
                entry.journal_id
            ),
        ));
    }
    match entry.target_kind.as_str() {
        "memory" => match entry.op.as_str() {
            "add" => {
                let after_str = entry.after_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing after_json on add journal")
                })?;
                let snap: MemoryRowSnapshot = serde_json::from_str(after_str)
                    .map_err(|e| RingError::internal(format!("corrupt journal after_json: {e}")))?;
                if !memory_row_matches_snapshot(tx, &snap)? {
                    return Err(RingError::new(
                        "not_undoable",
                        format!(
                            "memory item for journal '{}' has changed since add",
                            entry.journal_id
                        ),
                    ));
                }
                tx.execute(
                    "DELETE FROM ring_memory WHERE id = ?1 AND user_id = ?2",
                    params![snap.id, &entry.user_id],
                )
                .map_err(sql_err)?;
                tx.execute(
                    "DELETE FROM ring_memory_fts WHERE mem_id = ?1",
                    params![snap.id],
                )
                .map_err(sql_err)?;
                Ok(())
            }
            "update" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing before_json on memory journal")
                })?;
                let snap: MemoryRowSnapshot = serde_json::from_str(before_str).map_err(|e| {
                    RingError::internal(format!("corrupt journal before_json: {e}"))
                })?;
                if let Some(after_str) = entry.after_json.as_deref() {
                    let after_snap: MemoryRowSnapshot =
                        serde_json::from_str(after_str).map_err(|e| {
                            RingError::internal(format!("corrupt journal after_json: {e}"))
                        })?;
                    if !memory_row_matches_snapshot(tx, &after_snap)? {
                        return Err(RingError::new(
                            "not_undoable",
                            format!(
                                "memory item for journal '{}' has changed since update",
                                entry.journal_id
                            ),
                        ));
                    }
                }
                restore_memory_snapshot_tx(tx, &snap)
            }
            "delete" | "consolidate" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing before_json on memory journal")
                })?;
                let snap: MemoryRowSnapshot = serde_json::from_str(before_str).map_err(|e| {
                    RingError::internal(format!("corrupt journal before_json: {e}"))
                })?;
                if memory_row_conflicts_for_restore(tx, &snap)? {
                    return Err(RingError::new(
                        "not_undoable",
                        format!(
                            "memory item for journal '{}' already exists or was replaced",
                            entry.journal_id
                        ),
                    ));
                }
                restore_memory_snapshot_tx(tx, &snap)
            }
            "clear" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing before_json on clear journal")
                })?;
                let snaps: Vec<MemoryRowSnapshot> =
                    serde_json::from_str(before_str).map_err(|e| {
                        RingError::internal(format!("corrupt journal clear before_json: {e}"))
                    })?;
                for snap in &snaps {
                    if memory_row_conflicts_for_restore(tx, snap)? {
                        return Err(RingError::new(
                            "not_undoable",
                            format!(
                                "memory item for clear journal '{}' already exists or was replaced",
                                entry.journal_id
                            ),
                        ));
                    }
                }
                for snap in &snaps {
                    restore_memory_snapshot_tx(tx, snap)?;
                }
                Ok(())
            }
            other => Err(RingError::new(
                "not_undoable",
                format!("unsupported op '{other}'"),
            )),
        },
        "profile" => match entry.op.as_str() {
            "add" => {
                let after_str = entry.after_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing after_json on profile journal")
                })?;
                let prof: ProfileEntry = serde_json::from_str(after_str)
                    .map_err(|e| RingError::internal(format!("corrupt profile after_json: {e}")))?;
                let cur: Option<ProfileEntry> = tx
                    .query_row(
                        "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
                         FROM ring_profile WHERE id = ?1 AND user_id = ?2",
                        params![prof.id, &entry.user_id],
                        row_to_profile,
                    )
                    .optional()
                    .map_err(sql_err)?;
                if cur.as_ref().is_none_or(|c| {
                    c.category != prof.category
                        || c.key != prof.key
                        || c.value != prof.value
                        || c.tainted != prof.tainted
                        || c.updated_at != prof.updated_at
                }) {
                    return Err(RingError::new(
                        "not_undoable",
                        format!(
                            "profile entry for journal '{}' has changed since add",
                            entry.journal_id
                        ),
                    ));
                }
                tx.execute(
                    "DELETE FROM ring_profile WHERE id = ?1 AND user_id = ?2",
                    params![prof.id, &entry.user_id],
                )
                .map_err(sql_err)?;
                Ok(())
            }
            "update" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing before_json on profile journal")
                })?;
                let prof: ProfileEntry = serde_json::from_str(before_str).map_err(|e| {
                    RingError::internal(format!("corrupt profile before_json: {e}"))
                })?;
                if let Some(after_str) = entry.after_json.as_deref() {
                    let after_prof: ProfileEntry =
                        serde_json::from_str(after_str).map_err(|e| {
                            RingError::internal(format!("corrupt profile after_json: {e}"))
                        })?;
                    let cur: Option<ProfileEntry> = tx
                        .query_row(
                            "SELECT id, category, key, value, source_run_id, confidence, tainted, updated_at
                             FROM ring_profile WHERE id = ?1 AND user_id = ?2",
                            params![after_prof.id, &entry.user_id],
                            row_to_profile,
                        )
                        .optional()
                        .map_err(sql_err)?;
                    if cur.as_ref().is_none_or(|c| {
                        c.category != after_prof.category
                            || c.key != after_prof.key
                            || c.value != after_prof.value
                            || c.tainted != after_prof.tainted
                            || c.updated_at != after_prof.updated_at
                    }) {
                        return Err(RingError::new(
                            "not_undoable",
                            format!(
                                "profile entry for journal '{}' has changed since update",
                                entry.journal_id
                            ),
                        ));
                    }
                }
                tx.execute(
                    "INSERT INTO ring_profile (id, user_id, category, key, value, source_run_id, confidence, tainted, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(user_id, category, key) DO UPDATE SET
                       value = excluded.value,
                       source_run_id = excluded.source_run_id,
                       confidence = excluded.confidence,
                       tainted = excluded.tainted,
                       updated_at = excluded.updated_at",
                    params![
                        prof.id,
                        &entry.user_id,
                        &prof.category,
                        &prof.key,
                        &prof.value,
                        &prof.source_run_id,
                        prof.confidence,
                        i64::from(prof.tainted),
                        &prof.updated_at,
                    ],
                )
                .map_err(sql_err)?;
                Ok(())
            }
            "delete" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new("not_undoable", "missing before_json on profile journal")
                })?;
                let prof: ProfileEntry = serde_json::from_str(before_str).map_err(|e| {
                    RingError::internal(format!("corrupt profile before_json: {e}"))
                })?;
                restore_profile_entry_tx(tx, &entry.user_id, &entry.journal_id, &prof)
            }
            "clear" => {
                let before_str = entry.before_json.as_deref().ok_or_else(|| {
                    RingError::new(
                        "not_undoable",
                        "missing before_json on profile clear journal",
                    )
                })?;
                let entries: Vec<ProfileEntry> = serde_json::from_str(before_str).map_err(|e| {
                    RingError::internal(format!("corrupt profile clear before_json: {e}"))
                })?;
                for prof in &entries {
                    restore_profile_entry_tx(tx, &entry.user_id, &entry.journal_id, prof)?;
                }
                Ok(())
            }
            other => Err(RingError::new(
                "not_undoable",
                format!("unsupported profile op '{other}'"),
            )),
        },
        other => Err(RingError::new(
            "not_undoable",
            format!("unsupported target_kind '{other}'"),
        )),
    }
}

fn restore_profile_entry_tx(
    tx: &Transaction<'_>,
    user_id: &str,
    journal_id: &str,
    prof: &ProfileEntry,
) -> RingResult<()> {
    let conflict: Option<i64> = tx
        .query_row(
            "SELECT id FROM ring_profile WHERE id = ?1 OR (user_id = ?2 AND category = ?3 AND key = ?4)",
            params![prof.id, user_id, &prof.category, &prof.key],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    if conflict.is_some() {
        return Err(RingError::new(
            "not_undoable",
            format!("profile entry for journal '{journal_id}' already exists or was replaced"),
        ));
    }
    tx.execute(
        "INSERT INTO ring_profile (id, user_id, category, key, value, source_run_id, confidence, tainted, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            prof.id,
            user_id,
            &prof.category,
            &prof.key,
            &prof.value,
            &prof.source_run_id,
            prof.confidence,
            i64::from(prof.tainted),
            &prof.updated_at,
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn restore_memory_snapshot_tx(tx: &Transaction<'_>, snap: &MemoryRowSnapshot) -> RingResult<()> {
    let existing_by_id: Option<i64> = tx
        .query_row(
            "SELECT id FROM ring_memory WHERE id = ?1",
            params![snap.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    let tainted_i = i64::from(snap.tainted);
    let restored_id = if existing_by_id.is_some() {
        tx.execute(
            "UPDATE ring_memory
             SET bot_id = ?1, kind = ?2, key = ?3, value = ?4, inclusion = ?5, expires_at = ?6, source_run_id = ?7, tainted = ?8, updated_at = ?9
             WHERE id = ?10 AND user_id = ?11",
            params![
                snap.bot_id.as_deref(),
                &snap.kind,
                &snap.key,
                &snap.value,
                &snap.inclusion,
                snap.expires_at.as_deref(),
                snap.source_run_id.as_deref(),
                tainted_i,
                &snap.updated_at,
                snap.id,
                &snap.user_id,
            ],
        )
        .map_err(sql_err)?;
        snap.id
    } else {
        tx.execute(
            "DELETE FROM ring_memory WHERE user_id = ?1 AND COALESCE(bot_id, '') = COALESCE(?2, '') AND kind = ?3 AND key = ?4",
            params![&snap.user_id, snap.bot_id.as_deref(), &snap.kind, &snap.key],
        )
        .map_err(sql_err)?;
        tx.execute(
            "INSERT INTO ring_memory (id, user_id, bot_id, kind, key, value, inclusion, expires_at, source_run_id, tainted, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![
                snap.id,
                &snap.user_id,
                snap.bot_id.as_deref(),
                &snap.kind,
                &snap.key,
                &snap.value,
                &snap.inclusion,
                snap.expires_at.as_deref(),
                snap.source_run_id.as_deref(),
                tainted_i,
                &snap.updated_at,
            ],
        )
        .map_err(sql_err)?;
        snap.id
    };
    sync_memory_fts_tx(
        tx,
        restored_id,
        &snap.user_id,
        snap.bot_id.as_deref(),
        &snap.kind,
        &snap.key,
        &snap.value,
        snap.tainted,
    )?;
    Ok(())
}

fn normalize_mem_text(s: &str) -> String {
    s.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_memory_near_duplicate(a: &MemoryItem, b: &MemoryItem) -> bool {
    let va = normalize_mem_text(&a.value);
    let vb = normalize_mem_text(&b.value);
    if va.is_empty() || vb.is_empty() {
        return false;
    }
    if va == vb {
        return true;
    }
    let ka = normalize_mem_text(&a.key);
    let kb = normalize_mem_text(&b.key);
    if ka == kb {
        let ta: HashSet<&str> = va.split_whitespace().collect();
        let tb: HashSet<&str> = vb.split_whitespace().collect();
        let inter = ta.intersection(&tb).count();
        let union = ta.union(&tb).count().max(1);
        return inter * 100 >= union * 85;
    }
    false
}

fn row_to_memory_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryItem> {
    Ok(MemoryItem {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        kind: row.get(2)?,
        key: row.get(3)?,
        value: row.get(4)?,
        inclusion: row.get(5)?,
        expires_at: row.get(6)?,
        source_run_id: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn row_to_memory_journal(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryJournalEntry> {
    Ok(MemoryJournalEntry {
        id: row.get(0)?,
        journal_id: row.get(1)?,
        user_id: row.get(2)?,
        bot_id: row.get(3)?,
        op: row.get(4)?,
        target_kind: row.get(5)?,
        item_key: row.get(6)?,
        before_json: row.get(7)?,
        after_json: row.get(8)?,
        source_run_id: row.get(9)?,
        tainted: row.get::<_, i64>(10)? != 0,
        undone: row.get::<_, i64>(11)? != 0,
        created_at: row.get(12)?,
        undone_at: row.get(13)?,
    })
}

fn row_to_card(row: &rusqlite::Row<'_>) -> rusqlite::Result<RingCardRow> {
    Ok(RingCardRow {
        card_id: row.get(0)?,
        thread_id: row.get(1)?,
        run_id: row.get(2)?,
        user_id: row.get(3)?,
        kind: row.get(4)?,
        status: row.get(5)?,
        approval_id: row.get(6)?,
        expires_at: row.get(7)?,
        payload_json: row.get(8)?,
        resolution_json: row.get(9)?,
        created_at: row.get(10)?,
        resolved_at: row.get(11)?,
    })
}

fn row_to_inbox_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<RingInboxRow> {
    Ok(RingInboxRow {
        item_id: row.get(0)?,
        user_id: row.get(1)?,
        tab: row.get(2)?,
        source: row.get(3)?,
        thread_id: row.get(4)?,
        run_id: row.get(5)?,
        routine_id: row.get(6)?,
        card_id: row.get(7)?,
        title: row.get(8)?,
        summary: row.get(9)?,
        ref_json: row.get(10)?,
        read_at: row.get(11)?,
        resolved_at: row.get(12)?,
        created_at: row.get(13)?,
    })
}

fn row_to_routine(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRow> {
    let missed_raw: String = row.get(12)?;
    let overlap_raw: String = row.get(13)?;
    let loc_raw: String = row.get(14)?;
    Ok(RoutineRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        bot_id: row.get(2)?,
        title_sentence: row.get(3)?,
        trigger_kind: row.get(4)?,
        schedule: row.get(5)?,
        recipe_id: row.get(6)?,
        slots_json: row.get(7)?,
        mode: row.get(8)?,
        watch_query_json: row.get(9)?,
        last_hash: row.get(10)?,
        quiet_hours: row.get(11)?,
        missed_policy: RoutineMissedPolicy::parse(&missed_raw).unwrap_or_default(),
        overlap_policy: RoutineOverlapPolicy::parse(&overlap_raw).unwrap_or_default(),
        run_location: RoutineRunLocation::parse(&loc_raw).unwrap_or_default(),
        until_at: row.get(15)?,
        enabled: row.get::<_, i64>(16)? != 0,
        fail_count: row.get(17)?,
        running_since: row.get(18)?,
        last_run_at: row.get(19)?,
        last_status: row.get(20)?,
        next_run_at: row.get(21)?,
        created_from_run_id: row.get(22)?,
        thread_id: row.get(23)?,
        queued_trigger: row.get::<_, i64>(24)? != 0,
        created_at: row.get(25)?,
        updated_at: row.get(26)?,
    })
}

fn row_to_routine_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRunRow> {
    Ok(RoutineRunRow {
        id: row.get(0)?,
        routine_id: row.get(1)?,
        run_id: row.get(2)?,
        triggered_at: row.get(3)?,
        finished_at: row.get(4)?,
        gate_outcome: row.get(5)?,
        notify_outcome: row.get(6)?,
        status: row.get(7)?,
        result_hash: row.get(8)?,
        summary: row.get(9)?,
        error: row.get(10)?,
    })
}
