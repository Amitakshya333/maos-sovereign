# MAOS Coworker Contracts (CW-00 Frozen Specification)

Status: **CW-00 Frozen Specification (Approved with Amendments A1–A11)**  
Extends: `docs/ring/CONTRACTS.md` (C1–C12) additively. Existing `/api/chat` and Ring C1–C12 routes, request shapes, and SSE events remain untouched.

> **Change rule:** Once Claude approves this document (`CONTRACTS APPROVED`), changing any frozen wire format, table column, config key, or endpoint requires a written ruling from Claude + `lead`.

---

## 1. SSE Event Additions (Extends C4; Additive Only)

Nothing is removed or renamed in C4. Existing `thinking`, `agent_thought`, `token`, `plan`, `step`, `tool_call`, `tool_result`, `approval_required`, `approval_resolved`, `draft_ready`, `draft_queued`, `draft_sent`, `draft_cancelled`, `verifier`, `done`, `error`, `paused`, `interrupted`, `missing_input` stay intact.

UI gating is controlled by `[ring.display]` config keys (Section 6); the backend still emits the events so the Inspector Drawer (`CW-03`) has full provenance.

### 1.1 `reply`
Primary coworker answer bubble (rendered first in Reply-First UX):
```json
{
  "run_id": "rr_3fa9c2d41b07",
  "thread_id": "th_9a12cc018812",
  "bot_id": "analyst",
  "text_md": "Daily total across the 3 locations dropped 38% compared to Tuesday.",
  "citations": [
    {
      "kind": "file",
      "ref": "downloads:/sales_summary.xlsx",
      "label": "sales_summary.xlsx",
      "scope": "ops"
    }
  ]
}
```

### 1.2 `activity_summary`
Collapsed plain-language execution summary rendered directly below a `reply`:
```json
{
  "run_id": "rr_3fa9c2d41b07",
  "duration_ms": 4210,
  "steps": [
    { "step_id": "s1", "label": "Read sales_summary.xlsx", "ok": true, "agent": "analyst" },
    { "step_id": "s2", "label": "Compare period totals", "ok": true, "agent": "analyst" }
  ],
  "tools_used": 2,
  "on_device": true
}
```

### 1.3 `memory_changed`
Emitted whenever coworker memory or user "About me" memory mutates (supports one-line Undo toast):
```json
{
  "user_id": "local:admin",
  "bot_id": "writer",
  "op": "add",
  "line": "Deliver weekly summaries as .xlsx spreadsheets.",
  "journal_id": "mj_001928ab34cd"
}
```
`bot_id` is `null` for user-level "About me" memory (`ring_profile`), or `<bot_id>` for coworker-scoped memory.  
`op`: `"add" | "update" | "delete" | "consolidate" | "undo"`.

### 1.4 `card`
Non-blocking interactive card streamed into the thread + synced to Inbox:
```json
{
  "card_id": "crd_7812ab90cd12",
  "thread_id": "th_9a12cc018812",
  "run_id": "rr_3fa9c2d41b07",
  "kind": "approval",
  "title": "Send summary email to ops-lead@company.local",
  "body": "Review recipients, subject, and verified numeric values before queueing send.",
  "status": "pending",
  "expires_at": null,
  "payload": {
    "approval_id": "apr_0123456789",
    "tier": "strict",
    "allow_always": false
  }
}
```
`kind`: `"approval" | "question" | "plan"`.  
`status`: `"pending" | "resolved" | "expired" | "denied" | "inactive"`.  
`expires_at`: `null` for interactive run cards (become `"inactive"` on run end/cancel); RFC 3339 UTC `now + 24h` for unattended routine cards.  
Rule: **`allow_always` MUST be `false`** on `strict` tier (email send).

### 1.5 `inbox_item`
Notification pushed to Inbox (`needs_you | fyi | done`):
```json
{
  "item_id": "inb_1092ab34ef56",
  "tab": "needs_you",
  "source": "routine",
  "thread_id": "th_9a12cc018812",
  "run_id": "rr_3fa9c2d41b07",
  "routine_id": "rtn_5501ab980011",
  "title": "Action approval required from Morning Monitor",
  "summary": "Routine proposed moving 3 expired export files to quarantine.",
  "ref_json": { "card_id": "crd_7812ab90cd12" },
  "created_at": "2026-12-08T08:00:05Z"
}
```
`source`: `"run" | "routine" | "brief" | "discovery"`.

### 1.6 `thread_files`
Replaces/updates the active thread's file chip list in the right Context Panel:
```json
{
  "thread_id": "th_9a12cc018812",
  "files": [
    {
      "vpath": "documents:/report_q4.pdf",
      "name": "report_q4.pdf",
      "kind": "pdf",
      "role": "read",
      "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
      "doc_handle": "td_0188ab92cd10"
    }
  ]
}
```
`role`: `"read" | "produced"`.

---

## 2. SQLite Schemas

### 2.1 `ring.sqlite` Additions (Next Migration; Additive)

#### `ring_memory` Addition (A6)
```sql
ALTER TABLE ring_memory ADD COLUMN inclusion TEXT NOT NULL DEFAULT 'relevant'; -- 'always' | 'relevant'
```
- `'always'` lines are injected into `<memory>` every turn within `memory_cap_chars`.
- `'relevant'` lines are recalled by keyword/FTS5 match within `memory_cap_chars`.

#### `ring_memory_journal`
Records every create/update/delete/consolidate on user or coworker memory for deterministic Undo:
```sql
CREATE TABLE IF NOT EXISTS ring_memory_journal (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  journal_id     TEXT NOT NULL UNIQUE,      -- "mj_" + 12 hex
  user_id        TEXT NOT NULL,
  bot_id         TEXT,                      -- NULL = "About me", non-NULL = coworker bot_id
  op             TEXT NOT NULL,             -- add | update | delete | consolidate | undo
  target_kind    TEXT NOT NULL,             -- memory | profile
  item_key       TEXT NOT NULL,
  before_json    TEXT,                      -- NULL on add
  after_json     TEXT,                      -- NULL on delete
  source_run_id  TEXT,
  tainted        INTEGER NOT NULL DEFAULT 0,
  undone         INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,             -- RFC 3339 UTC
  undone_at      TEXT
);
CREATE INDEX IF NOT EXISTS idx_ring_mem_journal_user
  ON ring_memory_journal(user_id, created_at DESC, id DESC);
```

#### `ring_routines` and `ring_routine_runs`
```sql
CREATE TABLE IF NOT EXISTS ring_routines (
  id                   TEXT PRIMARY KEY,    -- "rtn_" + 12 hex
  user_id              TEXT NOT NULL,
  bot_id               TEXT NOT NULL,
  title_sentence       TEXT NOT NULL,
  trigger_kind         TEXT NOT NULL,       -- schedule | watch | check_back
  schedule             TEXT NOT NULL,       -- "weekdays 08:00" | "daily 23:30" | "every 30m" | RFC3339 (one-shot check_back)
  recipe_id            TEXT NOT NULL,
  slots_json           TEXT NOT NULL DEFAULT '{}',
  mode                 TEXT NOT NULL,       -- tell | act
  watch_query_json     TEXT NOT NULL DEFAULT '{}',
  last_hash            TEXT,
  quiet_hours          TEXT NOT NULL DEFAULT '', -- e.g. "22:00-07:00" or ""
  missed_policy        TEXT NOT NULL DEFAULT 'skip',   -- skip | run_once (A7)
  overlap_policy       TEXT NOT NULL DEFAULT 'skip',   -- skip | wait (A7)
  run_location         TEXT NOT NULL DEFAULT 'thread', -- thread | main (A7)
  enabled              INTEGER NOT NULL DEFAULT 1,
  fail_count           INTEGER NOT NULL DEFAULT 0,
  running_since        TEXT,                -- non-NULL while active; guards skip-if-running
  last_run_at          TEXT,
  next_run_at          TEXT,
  created_from_run_id  TEXT,
  thread_id            TEXT,
  created_at           TEXT NOT NULL,
  updated_at           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ring_routines_due
  ON ring_routines(enabled, next_run_at);

CREATE TABLE IF NOT EXISTS ring_routine_runs (
  id             TEXT PRIMARY KEY,          -- "rrn_" + 12 hex
  routine_id     TEXT NOT NULL REFERENCES ring_routines(id) ON DELETE CASCADE,
  run_id         TEXT,
  triggered_at   TEXT NOT NULL,
  finished_at    TEXT,
  gate_outcome   TEXT NOT NULL,             -- precheck_skip | ran | quiet_hours_skip | overlapping_skip
  notify_outcome TEXT NOT NULL,             -- notified | dropped_normal | dropped_unchanged | pending_approval | error
  status         TEXT NOT NULL,             -- completed | skipped | failed | waiting_approval | needs_attention (A7)
  result_hash    TEXT,
  summary        TEXT NOT NULL DEFAULT '',
  error          TEXT
);
-- Note (A7): a routine run blocked on approval or question pauses with status 'needs_attention'
-- rather than failing, and resumes when answered.
CREATE INDEX IF NOT EXISTS idx_ring_routine_runs_rtn
  ON ring_routine_runs(routine_id, triggered_at DESC);
```

#### `ring_users`
```sql
CREATE TABLE IF NOT EXISTS ring_users (
  user_id          TEXT PRIMARY KEY,        -- e.g. "local:admin" | "usr_<slug>"
  display_name     TEXT NOT NULL,
  token_hash       TEXT NOT NULL UNIQUE,    -- hex(SHA-256(bearer_token))
  groups_json      TEXT NOT NULL DEFAULT '[]',     -- JSON array of group strings
  clearances_json  TEXT NOT NULL DEFAULT '["internal"]', -- ordered subset of public|internal|confidential|restricted + pack labels
  enabled          INTEGER NOT NULL DEFAULT 1,
  created_at       TEXT NOT NULL
);
```

#### `ring_thread_docs`
Supports P3.3 thread document reuse without re-scanning disk unless `(vpath, sha256)` changes. `extracted_text` is capped at `200000` chars per row (`char_count` records the full un-truncated character length, and `truncated = 1` when capped). Thread docs originating from a tainted read stay tainted (`tainted = 1`):
```sql
CREATE TABLE IF NOT EXISTS ring_thread_docs (
  doc_handle     TEXT PRIMARY KEY,          -- "td_" + 12 hex
  thread_id      TEXT NOT NULL,
  user_id        TEXT NOT NULL,
  vpath          TEXT NOT NULL,
  name           TEXT NOT NULL,
  kind           TEXT NOT NULL,
  role           TEXT NOT NULL,             -- read | produced
  sha256         TEXT NOT NULL,
  extracted_text TEXT NOT NULL DEFAULT '',  -- capped at 200000 chars
  char_count     INTEGER NOT NULL DEFAULT 0, -- full un-truncated character count
  truncated      INTEGER NOT NULL DEFAULT 0, -- 1 if extracted_text was capped at 200000 chars
  tainted        INTEGER NOT NULL DEFAULT 0, -- 1 if source read carried taint
  created_at     TEXT NOT NULL,
  UNIQUE (thread_id, vpath, sha256)
);
CREATE INDEX IF NOT EXISTS idx_ring_thread_docs_thread
  ON ring_thread_docs(thread_id, created_at DESC);
```

#### `ring_cards` and `ring_inbox`
```sql
CREATE TABLE IF NOT EXISTS ring_cards (
  card_id         TEXT PRIMARY KEY,         -- "crd_" + 12 hex
  thread_id       TEXT,
  run_id          TEXT,
  user_id         TEXT NOT NULL,
  kind            TEXT NOT NULL,            -- approval | question | plan
  status          TEXT NOT NULL,            -- pending | resolved | expired | denied | inactive
  approval_id     TEXT,
  expires_at      TEXT,                     -- NULL for interactive cards; now+24h UTC for unattended routine cards (A8)
  payload_json    TEXT NOT NULL,
  resolution_json TEXT,
  created_at      TEXT NOT NULL,
  resolved_at     TEXT
);
CREATE INDEX IF NOT EXISTS idx_ring_cards_user
  ON ring_cards(user_id, status, expires_at);
-- Note (A8): Interactive cards wait with expires_at = NULL until answered or their run ends/cancels
-- (transitioning to 'inactive', UI displays "This approval is no longer active").
-- Unattended routine cards expire at now+24h and count as deny.

CREATE TABLE IF NOT EXISTS ring_inbox (
  item_id      TEXT PRIMARY KEY,            -- "inb_" + 12 hex
  user_id      TEXT NOT NULL,
  tab          TEXT NOT NULL,               -- needs_you | fyi | done
  source       TEXT NOT NULL,               -- run | routine | brief | discovery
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
```

---

### 2.2 `vault/raw.sqlite` (`sovereign-vault`)

Every queryable row in `vault/raw.sqlite` and `kb_facts` carries `scope`, `labels_json`, and `clearance_level` (integer `0=public`, `1=internal`, `2=confidential`, `3=restricted`) so filtering happens strictly inside SQL `WHERE` clauses before ranking or aggregation. (`labels_json` plus the active pack definitions are the sole label mechanism.)

#### `vault_sources`
```sql
CREATE TABLE IF NOT EXISTS vault_sources (
  source_id       TEXT PRIMARY KEY,         -- "src_" + 12 hex or explicit slug
  kind            TEXT NOT NULL,            -- drop_folder | watched_folder | sql_ro | mqtt
  location        TEXT NOT NULL,            -- folder path / URI / broker topic filter
  scope           TEXT NOT NULL,            -- scope slug, e.g. "ops", "finance", "private:local:admin"
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1, -- defaults to 1 ("internal") per PLAN P6
  retention_days  INTEGER NOT NULL DEFAULT 90,
  schema_hash     TEXT NOT NULL DEFAULT '',
  enabled         INTEGER NOT NULL DEFAULT 1,
  last_polled_at  TEXT,
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);
```

#### `doc_manifest`
```sql
CREATE TABLE IF NOT EXISTS doc_manifest (
  doc_id          TEXT PRIMARY KEY,         -- "doc_" + 16 hex or KB doc_id
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  source_path     TEXT NOT NULL,
  filename        TEXT NOT NULL,
  media_type      TEXT NOT NULL,            -- csv | xlsx | json | ndjson | pdf | docx | md | txt | image
  sha256          TEXT NOT NULL,
  size_bytes      INTEGER NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  status          TEXT NOT NULL DEFAULT 'active', -- active | superseded | deleted
  retention_until TEXT,                     -- RFC 3339 UTC or NULL
  ingested_at     TEXT NOT NULL,
  updated_at      TEXT NOT NULL,
  UNIQUE (source_id, source_path, sha256)
);
CREATE INDEX IF NOT EXISTS idx_doc_manifest_scope
  ON doc_manifest(scope, clearance_level, status);
```

#### `series_points`
```sql
CREATE TABLE IF NOT EXISTS series_points (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  entity          TEXT NOT NULL,
  metric          TEXT NOT NULL,
  ts              TEXT NOT NULL,            -- RFC 3339 UTC normalized
  val             REAL NOT NULL,
  unit            TEXT NOT NULL DEFAULT '',
  quality         TEXT NOT NULL DEFAULT 'good', -- good | missing | estimated | flagged
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  ingested_at     TEXT NOT NULL,
  UNIQUE (source_id, scope, entity, metric, ts)
);
CREATE INDEX IF NOT EXISTS idx_series_points_lookup
  ON series_points(scope, clearance_level, entity, metric, ts);
```

#### `series_hourly`
```sql
CREATE TABLE IF NOT EXISTS series_hourly (
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  scope           TEXT NOT NULL,
  clearance_level INTEGER NOT NULL DEFAULT 1,
  entity          TEXT NOT NULL,
  metric          TEXT NOT NULL,
  hour            TEXT NOT NULL,            -- "YYYY-MM-DDTHH:00:00Z"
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
```

#### `records`
For non-numeric tabular rows (orders, schedules, events, inspection logs, invoice lines):
```sql
CREATE TABLE IF NOT EXISTS records (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  source_id       TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  row_key         TEXT NOT NULL,            -- deterministic hash of (doc_id/table, row_index, primary fields)
  row_json        TEXT NOT NULL,
  ts              TEXT NOT NULL,            -- RFC 3339 UTC or ingested_at fallback
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  ingested_at     TEXT NOT NULL,
  UNIQUE (source_id, row_key)
);
CREATE INDEX IF NOT EXISTS idx_records_scope_ts
  ON records(scope, clearance_level, ts DESC);
```

#### `source_profiles`
```sql
CREATE TABLE IF NOT EXISTS source_profiles (
  profile_id    TEXT PRIMARY KEY,           -- "prf_" + 12 hex
  source_id     TEXT NOT NULL REFERENCES vault_sources(source_id) ON DELETE CASCADE,
  schema_hash   TEXT NOT NULL,
  profile_json  TEXT NOT NULL,
  profiled_at   TEXT NOT NULL
);
```

#### `kb_facts` (Bi-temporal facts; P5.5)
Rows are **superseded** (`valid_to` + `superseded_by`), **never deleted**.
```sql
CREATE TABLE IF NOT EXISTS kb_facts (
  id              TEXT PRIMARY KEY,         -- "fct_" + 12 hex
  subject         TEXT NOT NULL,
  predicate       TEXT NOT NULL,
  object          TEXT NOT NULL,
  unit            TEXT NOT NULL DEFAULT '',
  valid_from      TEXT NOT NULL,            -- RFC 3339 UTC
  valid_to        TEXT,                     -- NULL = currently valid
  ingested_at     TEXT NOT NULL,
  source_kind     TEXT NOT NULL,            -- raw | doc | digest
  source_id       TEXT NOT NULL,
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  superseded_by   TEXT REFERENCES kb_facts(id),
  review_status   TEXT NOT NULL DEFAULT 'committed' -- committed | pending_review | rejected
);
CREATE INDEX IF NOT EXISTS idx_kb_facts_subject_time
  ON kb_facts(subject, valid_from, valid_to, scope, clearance_level);
```

#### `vault_notes` and `vault_links` (Vault Index)
Every `/api/vault/{tree,note,backlinks,tags,graph,calendar}` endpoint MUST query `vault_notes` and `vault_links` with the `Caller` SQL `WHERE` filter (never unfiltered disk walks). Backlinks from notes the caller is not cleared to view MUST NOT appear — not even as a count.
```sql
CREATE TABLE IF NOT EXISTS vault_notes (
  path            TEXT PRIMARY KEY,         -- "<scope>/<rel>.md"
  scope           TEXT NOT NULL,
  labels_json     TEXT NOT NULL DEFAULT '[]',
  clearance_level INTEGER NOT NULL DEFAULT 1,
  title           TEXT NOT NULL,
  note_kind       TEXT NOT NULL,            -- daily | entity | weekly | monthly
  date            TEXT,                     -- "YYYY-MM-DD" when applicable, else NULL
  sha256          TEXT NOT NULL,
  updated_at      TEXT NOT NULL             -- RFC 3339 UTC
);
CREATE INDEX IF NOT EXISTS idx_vault_notes_scope_kind_date
  ON vault_notes(scope, clearance_level, note_kind, date);

CREATE TABLE IF NOT EXISTS vault_links (
  src_path TEXT NOT NULL REFERENCES vault_notes(path) ON DELETE CASCADE,
  dst_path TEXT NOT NULL,
  kind     TEXT NOT NULL,                   -- wikilink | tag | entity
  PRIMARY KEY (src_path, dst_path, kind)
);
CREATE INDEX IF NOT EXISTS idx_vault_links_dst
  ON vault_links(dst_path);
```

---

### 2.3 `kb.sqlite` Additions (`sovereign-kb`; Additive Migration)

Additive columns added to `docs` and `chunks` so existing KB records default to the caller/workstation private scope (`'private:local:admin'` or configured workstation scope):
```sql
ALTER TABLE docs ADD COLUMN scope TEXT NOT NULL DEFAULT 'private:local:admin';
ALTER TABLE docs ADD COLUMN labels_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE docs ADD COLUMN clearance_level INTEGER NOT NULL DEFAULT 1;
CREATE INDEX IF NOT EXISTS idx_docs_scope_clearance ON docs(scope, clearance_level);

ALTER TABLE chunks ADD COLUMN scope TEXT NOT NULL DEFAULT 'private:local:admin';
ALTER TABLE chunks ADD COLUMN labels_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE chunks ADD COLUMN clearance_level INTEGER NOT NULL DEFAULT 1;
CREATE INDEX IF NOT EXISTS idx_chunks_scope_clearance ON chunks(scope, clearance_level);
```
**Query invariant:** Both FTS5 `MATCH` queries (joining `chunks_fts` -> `chunks`/`docs`) and vector similarity search (joining `vectors` -> `chunks`/`docs`) MUST join through these columns and apply the full `Caller` SQL `WHERE` predicate (`scope`, `clearance_level`, `labels_json`) **before** `ORDER BY rank` / cosine score sorting / `LIMIT`.

---

## 3. Discovery Schemas

### 3.1 `source_profile` JSON (Produced Deterministically, Zero LLM)
```json
{
  "schema_version": 1,
  "source_id": "src_01",
  "scope": "ops",
  "schema_hash": "a91c...",
  "profiled_at": "2026-12-08T09:00:00Z",
  "files_scanned": 3,
  "row_count": 2160,
  "timestamp_column": {
    "name": "timestamp",
    "format": "rfc3339_or_iso8601",
    "min_ts": "2026-11-08T00:00:00Z",
    "max_ts": "2026-12-07T23:00:00Z",
    "interval_secs_median": 3600,
    "gap_count": 2
  },
  "entity_columns": [
    {
      "column": "unit_id",
      "cardinality": 4,
      "null_count": 0,
      "sample_values": ["U-01", "U-02", "U-03", "U-04"]
    }
  ],
  "numeric_columns": [
    {
      "column": "temp_c",
      "parsed_unit": "C",
      "min": 18.2,
      "p50": 42.1,
      "p95": 48.0,
      "max": 89.4,
      "null_count": 0
    }
  ],
  "event_columns": [
    {
      "column": "status",
      "cardinality": 3,
      "values": ["ok", "warn", "halt"]
    }
  ],
  "documents": [
    {
      "filename": "sop_manual.pdf",
      "media_type": "pdf",
      "headings": ["Operating Limits", "Daily Checks"]
    }
  ]
}
```

### 3.2 `domain.toml` Schema (Constrained LLM Draft, Validated Against Profiles)
Every `id_column`, `source_column`, and `sources` entry MUST match a real column / `source_id` from `source_profile`. Invalid drafts are repaired or rejected; `confirmed = false` until the owner confirms via `/api/discovery/confirm`.

```toml
version = 1
confirmed = false
confirmed_at = ""
org_kind_guess = "cold-chain logistics"

[glossary]
entity_singular = "truck"
entity_plural = "trucks"
location_singular = "route"

[[entities]]
name = "truck"
plural = "trucks"
id_column = "truck_id"
sources = ["src_01"]

[[metrics]]
name = "cargo_temp"
unit = "C"
entity = "truck"
source_column = "temp_c"
good_direction = "band"          # lower | higher | band

[[events]]
name = "door_open"
source_column = "door_state"
description = "Cargo compartment door opened or closed"

[[suggested_coworkers]]
id = "analyst"
role_template = "analyst"
display_name = "Fleet Analyst"
persona = "Calm, concise, cites exact readings and timestamps."
greeting = "Morning. Ready to inspect recent telemetry and logs."

[[suggested_routines]]
title_sentence = "Summarise overnight anomalies across active trucks every weekday at 08:00"
trigger_kind = "schedule"
schedule = "weekdays 08:00"
recipe_id = "telemetry_report"
mode = "tell"
```

---

## 4. Identity, `Caller`, and Label Packs (P6)

### 4.1 `Caller` Struct & Authorization Context
Every KB, vault, series, records, and facts API / company tool requires a `Caller`:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub user_id: String,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
}
```
- **Clearance hierarchy:**
  - `0` = `"public"`
  - `1` = `"internal"` (default for new sources)
  - `2` = `"confidential"`
  - `3` = `"restricted"`
- A caller's maximum numeric clearance `max_clearance_level(&caller.clearances)` gates `row.clearance_level <= caller_level`.
- **Label packs:** additional clearance tags (e.g., `"pii"`, `"finance"`, `"hr"`, `"health"`, `"export-control"`). Every label in `row.labels_json` whose pack specifies a `required_clearance` requires that clearance in `caller.clearances`. **Fail-closed rule:** any label on a row with no matching loaded pack definition is treated as requiring a clearance with the exact same name as that label.
- **Scope membership:** `caller.groups` must match `row.scope` (or `row.scope == format!("private:{}", caller.user_id)`, or `"*"` / `"admin"` in `caller.groups` for workstation mode / admin).
- **SQL invariant:** Access filtering MUST execute inside SQL `WHERE` clauses BEFORE `LIMIT`, ranking, FTS match scoring, or vector scoring.

### 4.2 Label Pack TOML Schema
Stored under `<data_dir>/vault/label_packs/*.toml` or built-in packs:
```toml
id = "pii"
description = "Personally identifiable identifiers"
required_clearance = "pii"
min_level = "confidential"       # public | internal | confidential | restricted
labels = ["email", "phone", "national_id"]

[[detectors]]
name = "national_id_token"
regex = "(?i)\\b(ssn|aadhaar|pan|passport)[-: ]*[A-Z0-9]{4,}"
```

---

## 5. HTTP Endpoints (Frozen Contracts)

All endpoints live under `/api`, require `Authorization: Bearer <token>`, pass Host/Origin checks, resolve `Caller` from the Bearer token (`ring_users` lookup in org mode; admin workstation `Caller` for daemon token), and return JSON errors in `{"error": "<code>: <message>"}`.

**Admin-only mutations:** The following endpoints require an admin `Caller` (`"*"` or `"admin"` in `caller.groups`) and MUST return `403 {"error": "forbidden: admin required"}` otherwise:
- `POST /api/vault/sources` (`location` for directory sources MUST be an existing directory on disk and MUST be canonicalized before storing; reject invalid paths with `400 {"error": "invalid_input: ..."}`)
- `DELETE /api/vault/sources/{id}`
- `POST /api/vault/digest/run`
- `POST /api/vault/export` (`dest_dir` MUST resolve within configured `vault.export_root`, default `"<data_dir>/vault/exports"`; reject any path outside it with `400 {"error": "export_path_outside_root: ..."}`)
- `POST /api/discovery/confirm`

### 5.1 `/api/vault/*`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/vault/sources` | — | `{ "sources": [{ "source_id", "kind", "location", "scope", "labels", "clearance", "retention_days", "enabled", "last_polled_at" }] }` |
| `POST /api/vault/sources` | `{ "kind", "location", "scope", "labels"?, "clearance"?, "retention_days"? }` | `201` `{ "source": { ... } }` (admin only; `location` existing dir, canonicalized) |
| `DELETE /api/vault/sources/{id}` | — | `200` `{ "deleted": true, "source_id" }` (admin only) |
| `GET /api/vault/tree` | `?scope=...` | `{ "scopes": [{ "scope", "nodes": [{ "path", "name", "kind", "updated_at", "children"? }] }] }` (SQL `vault_notes` filtered by `Caller`) |
| `GET /api/vault/note` | `?path=<scope/rel.md>` | `{ "path", "scope", "frontmatter", "content_md", "links": string[], "backlinks": string[], "tags": string[], "sha256" }` (`vault_notes` + `vault_links` filtered by `Caller`; uncleared backlinks omitted completely) |
| `GET /api/vault/backlinks` | `?path=<scope/rel.md>` | `{ "path", "backlinks": [{ "source_path", "title", "snippet" }] }` (`vault_links` joined to `vault_notes` with `Caller` filter; hidden notes never counted) |
| `GET /api/vault/tags` | `?scope=...` | `{ "tags": [{ "tag", "count", "notes": string[] }] }` (SQL `vault_notes` filtered by `Caller`) |
| `GET /api/vault/graph` | `?scope=...` | `{ "nodes": [{ "id", "label", "scope", "kind", "degree" }], "edges": [{ "source", "target", "kind" }] }` (`vault_notes` + `vault_links` filtered by `Caller`) |
| `GET /api/vault/calendar` | `?month=YYYY-MM&scope=...` | `{ "month", "days": [{ "date", "path", "scope", "anomaly_count" }] }` (SQL `vault_notes` filtered by `Caller`) |
| `GET /api/vault/search` | `?q=...&scope=...&limit=20` | `{ "hits": [{ "doc_id", "title", "path", "scope", "snippet", "score" }] }` |
| `POST /api/vault/series/query` | `{ "entity"?, "metric"?, "scope"?, "from_ts"?, "to_ts"?, "agg"?: "raw"\|"hourly", "limit"?: number }` | `{ "rows": [{ "entity", "metric", "ts", "val", "min"?, "max"?, "avg"?, "n"?, "unit", "scope" }] }` |
| `POST /api/vault/facts/query` | `{ "subject", "as_of"?, "predicate"?, "scope"? }` | `{ "facts": [{ "id", "subject", "predicate", "object", "unit", "valid_from", "valid_to", "source_kind", "source_id", "scope" }] }` |
| `POST /api/vault/digest/run` | `{ "scope"?, "date"? }` | `202`/`200` `{ "digests_written": number, "notes": string[] }` (admin only) |
| `POST /api/vault/export` | `{ "scope", "dest_dir" }` | `200` `{ "exported_files": number, "scope", "dest_dir" }` (admin only; `403` unless admin opted in for `scope` & caller cleared; `400 export_path_outside_root` if outside `vault.export_root`) |

### 5.2 `/api/discovery/*`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/discovery/status` | — | `{ "has_domain": bool, "confirmed": bool, "sources_profiled": number, "domain": DomainModel\|null }` |
| `POST /api/discovery/profile` | `{ "source_id"? }` | `{ "profiles": [SourceProfile] }` |
| `POST /api/discovery/draft` | `{ "source_ids"? }` | `{ "draft": DomainModel, "validation_warnings": string[] }` |
| `POST /api/discovery/confirm` | `{ "domain": DomainModel }` | `{ "confirmed": true, "confirmed_at", "coworkers_provisioned": string[] }` (admin only) |
| `GET /api/discovery/baselines` | `?scope=...&entity=...&since=...` | `{ "anomalies": [{ "entity", "metric", "ts", "val", "baseline_median", "z_score", "kind": "spike"\|"flatline"\|"gap"\|"new_extreme", "scope" }] }` |

### 5.3 `/api/routines/*`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/routines` | `?bot_id=...` | `{ "routines": [RoutineRow] }` |
| `POST /api/routines` | `{ "bot_id", "title_sentence", "trigger_kind", "schedule", "recipe_id", "slots_json"?, "mode"?, "watch_query_json"?, "quiet_hours"?, "missed_policy"?, "overlap_policy"?, "run_location"?, "thread_id"? }` | `201` `{ "routine": RoutineRow }` |
| `PATCH /api/routines/{id}` | `{ "enabled"?, "schedule"?, "quiet_hours"?, "mode"?, "missed_policy"?, "overlap_policy"?, "run_location"? }` | `200` `{ "routine": RoutineRow }` |
| `POST /api/routines/{id}/run` | — | `202`/`200` `{ "routine_run": RoutineRunRow }` |
| `DELETE /api/routines/{id}` | — | `200` `{ "deleted": true, "id" }` |
| `GET /api/routines/{id}/runs` | `?limit=20` | `{ "runs": [RoutineRunRow] }` |

### 5.4 `/api/memory/*`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/memory` | `?bot_id=...` | `{ "about_me": [ProfileEntry], "coworker_memory": { "always": [MemoryItem], "relevant": [MemoryItem] }, "stats": { "about_me_chars": number, "about_me_cap": 1400, "coworker_chars": number, "coworker_cap": number } }` (grouped by `inclusion`, A6) |
| `POST /api/memory` | `{ "target": "about_me"\|"coworker", "bot_id"?, "kind", "key", "value", "inclusion"?: "always"\|"relevant", "quote"? }` | `201` `{ "item": ..., "journal_id" }` or `409 {"error":"memory_full: ..."}` |
| `PATCH /api/memory/{id}` | `{ "value"?, "inclusion"?: "always"\|"relevant" }` | `200` `{ "item": ..., "journal_id" }` or `409 {"error":"memory_full: ..."}` (A6) |
| `DELETE /api/memory/{id}` | `?target=about_me\|coworker` | `200` `{ "deleted": true, "journal_id" }` |
| `GET /api/memory/journal` | `?limit=50` | `{ "entries": [MemoryJournalEntry] }` |
| `POST /api/memory/undo/{journal_id}` | — | `200` `{ "undone": true, "journal_id" }` or `409 {"error":"not_undoable: ..."}` |

### 5.5 `/api/inbox/*`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/inbox` | `?tab=needs_you\|fyi\|done&limit=50` | `{ "items": [InboxItem], "counts": { "needs_you": number, "fyi": number, "done": number } }` |
| `GET /api/inbox/brief` | `?date=YYYY-MM-DD` | `{ "date", "generated_at", "llm_used": false, "sections": [{ "title", "bullets": [{ "text", "scope", "ref"? }] }] }` |
| `POST /api/inbox/{item_id}/resolve` | `{ "action": "approve_once"\|"approve_always"\|"deny"\|"answer"\|"dismiss", "answer"?, "edits"? }` | `200` `{ "item": InboxItem, "card_status": string }` (`403` if `approve_always` attempted on `strict` tier) |

### 5.6 `/api/threads/{id}/files`
| Method & Path | Request / Query | Response Shape |
|---|---|---|
| `GET /api/threads/{id}/files` | — | `{ "thread_id": string, "files": [{ "doc_handle", "vpath", "name", "kind", "role": "read"\|"produced", "sha256", "char_count", "created_at" }] }` |

---

## 6. Configuration Keys (`sovereign.toml`)

Existing parsers must continue tolerating unknown keys when optional; new keys below have safe defaults:

```toml
[ring.display]
reasoning = "off"               # "off" | "on" (default "off")
tool_activity = "summary"       # "off" | "summary" | "full" (default "summary")
developer_mode = false          # reveals bottom host/stage/queue telemetry strip

[ring.brief]
time = "08:00"                  # local HH:MM daily brief refresh cadence

[vault]
enabled = false                 # master switch for company memory layer
raw_db = "vault/raw.sqlite"     # relative to data_dir if not absolute
notes_dir = "vault/notes"       # relative to data_dir if not absolute
domain_file = "vault/domain.toml"
digest_time = "23:30"           # local HH:MM nightly consolidation
drop_folder = ""                # optional polled drop directory (moved to done/ after ingest)
watched_folders = []            # optional list of { path, scope, labels?, clearance?, retention_days? }
poll_interval_secs = 30
retention_days = 90
label_packs = ["pii"]
external_export_scopes = []     # admin opt-in per scope for read-only Markdown export
export_root = "vault/exports"   # base directory for vault/export destinations (default "<data_dir>/vault/exports")
```

---

## 7. Coworker Role Templates & Group Chat Routing (A9–A11)

### 7.1 `bots/*.toml` Role Template Fields (A10, handled by Core in CW-02)
Replaces the free `avatar` initials field from `PLAN.md` P2.1:
```toml
persona          = "Calm, precise. Cites sources. Short answers unless asked."
avatar_color     = "teal"     # one of the 16 DESIGN.md D4 palette names
avatar_glyph     = "analyst"  # 'analyst' | 'monitor' | 'writer' | 'librarian' | 'specialist' | 'monogram'
greeting         = "Ready when you are."
memory_cap_chars = 2400
```

### 7.2 Memory Capture Cadence (A9)
Background capture runs when a thread is idle for `>= 15 min` with `>= 3` new turns, **OR** every `20` turns, **OR** on thread close — capped at **at most `20` ops per review**. (Replaces the 2-minute quiet rule in `PLAN.md` P3.1.)

### 7.3 Group Chat & `@mention` Routing (A11, for CW-08 / CW-11)
- `@mentions` route first; when no `@mention` is present, the existing deterministic router picks the target coworker/recipe.
- Coworker-to-coworker replies are capped at **`2` per root request** (loop guard).
- Delegated work appears in the user's chat **only** as the lead coworker's synthesized reply plus a `Steps` entry (`activity_summary`).
