# MAOS Coworker plan: Ring as an AI coworker, plus a company memory layer for any industry

Status: **v2 proposed 2026-12-08**, awaiting owner sign-off before CW-00.
Research basis: `docs/coworker/RESEARCH.md`. The existing design still holds: `docs/ring/ARCHITECTURE.md`, `CONTRACTS.md`, `SECURITY.md`.

v2 changes from v1:
- **Industry-agnostic.** No turbine or plant logic anywhere; the system discovers the domain itself.
- **No Codex.** Four Antigravity agents.
- A **UI redesign spec** taken from the owner's screenshots.
- **Built-in Obsidian-like vault viewer.** No third-party vault app is required.
- **The functional bugs** seen in the screenshots become package CW-01.

---

## P0 What MAOS is

```
MAOS Sovereign  (plug in → connect data → it figures out the business → ready)
├── Discovery: profiles every connected source, drafts a domain model, the owner confirms it
├── Company memory layer: raw store → nightly vault → agent index, filtered by label and scope
├── Ingest, KB, sandbox, HMAC audit, netmon, safety              (unchanged)
├── Daemon + local GGUF runtime                                  (unchanged)
└── Ring = the AI coworkers: roster, reply-first, memory, routines (reshaped)
```

**Rule: no industry is hard-coded.** No code path, bot, recipe or prompt may mention a specific industry, asset type or unit. Domain words (machine, patient, truck, store, batch, invoice and so on) come from the **discovered domain model** at runtime.

The tests use three unrelated industries to prove this (CW-00 fixtures). A package that only works on one of them fails.

**Keep:**
- recipes and JSON-schema-constrained calls;
- the dry-run → approve → apply → undo journal;
- taint tracking;
- `check_numerals` and `verify_calculation`;
- the HMAC audit log and netmon;
- threads and the KV-cache work.

We don't add a free tool loop, XML tool parsing or tool search.

---

## P1 Coworker UX spec

### P1.1 What is wrong today (owner screenshots, 2026-12-08)

| Where | Problem | Fix |
|---|---|---|
| Left panel | Raw prompt text as titles ("tead the file…"), a cryptic `5t`, meaningless ✓ marks, no dates, no grouping, no search, no sign of who you are talking to | **Roster on top** (coworkers with avatar, role, status dot), then threads **grouped Today / Yesterday / Earlier** with a **clean auto title**. The title is the first sentence with typos and paths stripped; the fast model may rewrite it to 5 words, with a deterministic fallback. Relative time, unread dot, hover menu (rename, pin, delete), search box |
| Thread header | `Thread th_dd9d… · Run rr_56c0… · completed · 2 s` | Coworker avatar + name + thread title. IDs only in the Inspector |
| Messages | `YOU · Turn 0`, `RING · completed`, an underlined "Inspect run" on every reply | Chat bubbles: avatar, name, relative time. Status only while working ("Analyst is reading invoice_totals.xlsx…"). Actions on hover: copy, retry, 👍/👎, **Inspect** (opens the drawer). Citations as **file chips** that open a preview |
| Right panel | Agents / Memory / Telemetry tabs, the first showing only "UNDO · Nothing to undo" | A **context panel** for the current conversation, described in P1.3. It never shows an empty "nothing" box. Telemetry moves to the Company and Admin view |
| Top bar | 5 status pills + Light/Dark buttons | **One sovereignty badge** (`● on-device · 0 external · audited`) with a popover holding the five checks. Theme moves to Settings |
| Bottom status bar | `Stage ANALYST (FAILED)` on a completed run; overlapping "Queue" text; Host and hotkey dev info | Hidden by default. A **Developer mode** toggle in Settings brings it back, and it must agree with the run state |
| Composer | Grey Send that looks disabled; users paste `C:\Users\…` paths | 📎 attach button plus drag-and-drop. A pasted path becomes a **file chip**. `@` opens the coworker picker. Send is primary-coloured when the input is non-empty |
| Empty and new thread | Blank | The coworker greets you, with 3–4 **suggestion chips** generated from the domain model and recent files |

### P1.2 Reply-first conversation

- **The reply is the message.** Under it is one row: `Worked for 42s · 6 steps`. It expands to plain-language steps from `activity_summary`, never raw thinking.
- `ring.display.reasoning = off|on` (default **off**). `ring.display.tool_activity = off|summary|full` (default **summary**).
- The old StepFeed, thinking and DelegationTree move into an **Inspector drawer**. They are kept for auditors and judges.
- Failures show as a one-line plain note. Self-changes show as a toast with Undo (`Remembered: you want reports as .xlsx · Undo`).

### P1.3 Right context panel (replaces Agents / Memory / Telemetry)

These sections render only when they have content, in this order:

1. **Working on this.** The coworker's card: avatar, role, the skills it may use, and other coworkers it pulled in (replaces the delegation tree for normal users).
2. **Files in this conversation.** Every document read or produced, as chips with open / preview / reveal-in-folder.
3. **Learned here.** Memory lines captured from this thread, each with Undo.
4. **Waiting for you.** Approval and question cards for this thread.
5. **Routines.** Routines created from this thread, as sentences with an on/off switch.
6. **Can undo.** The last applied file or email action with its undo window. It is shown **only if one exists**.

### P1.4 Surfaces

| Surface | Content |
|---|---|
| **Roster** | Ring (front desk; routes work) + coworkers instantiated from **role templates** (P2.1) |
| **Inbox** | Needs you / For your info / Done |
| **Coworker page** | Conversations · Routines · Memory · Skills · Activity |
| **About me** | Learned facts about the user, one per line, with Remove and an Undo journal |
| **Company** | The built-in vault viewer (P5.6) |
| **Onboarding** | First run: connect data → "Here is what I think your organisation does" → confirm or edit (P5.3) |
| **Overlay** | Ask → reply + one status row |

### P1.5 Cards (non-blocking, in the conversation and the Inbox)

- **Approval card:** Allow once / Always for this skill and folder / Deny. There is **no "Always" on the strict tier** (email send). Interactive cards stay open (`expires_at = NULL`) until answered or their run ends/cancels ("This approval is no longer active"); unattended routine cards hold for 24 h and then count as deny (ruling A8).
- **Question card** for missing details.
- **Plan card** only when there are side effects.
- Routines never auto-approve.

### P1.6 Visual bar

- One spacing scale and one radius scale.
- Avatars with a stable colour per coworker.
- Dark mode must match light mode feature for feature.
- Keyboard reachable, visible focus, `aria-live` on new replies.
- References from the research: Rakazo, OpenMausBot and DuskBot (contacts plus threads, "Worked for…", cards).

### P1.7 Daily brief card

Built **without the LLM** from yesterday's digest for the user's scopes: anomalies, entities with open items, pending approvals, routine results. It is edited in place. "Ask about this" starts a thread.

---

## P2 Persona, role templates, prompt layout

### P2.1 Role templates instead of industry bots

`bots/*.toml` becomes generic **role templates**:

| Template | Role |
|---|---|
| `analyst` | Analyses data and finds trends and anomalies |
| `monitor` | Watches sources and runs routines |
| `writer` | Writes reports, emails, summaries |
| `librarian` | Finds and reads documents, answers from them |
| `specialist` | A domain expert. Its prompt is filled from the domain model glossary |

Onboarding instantiates them with names and prompts filled from the domain model, for example "Operations Analyst" with `{entity_plural}` = "production lines". New fields:

```toml
persona      = "Calm, precise. Cites sources. Short answers unless asked."   # ≤ 300 chars
avatar_color = "teal"      # one of the 16 palette names (DESIGN.md D4 / ruling A10)
avatar_glyph = "analyst"   # 'analyst' | 'monitor' | 'writer' | 'librarian' | 'specialist' | 'monogram'
greeting     = "Morning. {anomaly_count} things changed overnight — want the detail?"
memory_cap_chars = 2400
```

### P2.2 Prompt layout (cache-stable)

```
[system, stable → KV-cached]  <identity> name, persona </identity>
                              <role> template prompt filled with domain glossary </role>
                              <rules> house rules + "memory is not evidence: verify with a tool; newer evidence wins" </rules>
[user message, volatile]      <memory> recalled lines ≤ cap </memory>
                              <context> thread checkpoint + last 2 exchanges verbatim + documents already read in this thread </context>
                              <now> local date/time </now>
                              user text
```

---

## P3 Memory v2, context, events

### P3.1 Memory (per user and per coworker, built on `ring_memory` / `ring_profile`)

- **Caps.** One fact per line. `memory_cap_chars` per coworker; 1400 chars for About me. A write past the cap returns `memory_full`, which forces consolidation.
- **Recall.** Keyword and FTS5 recall goes into `<memory>`.
- **Background capture.** Runs on thread idle `>= 15 min` with `>= 3` new turns, OR every `20` turns, OR on thread close (at most `20` ops per review; ruling A9). One constrained call returns `[{kind, line, quote}]`. A fact about the person is rejected unless `quote` is a substring of one of their messages. Capture never turns a one-off into a preference and never stores tool failures.
- **Taint.** Tainted runs never write memory.
- **Journal.** `ring_memory_journal(id, user_id, bot_id, op, before, after, source_run_id, at)` records every change, and Undo replays it.
- **Nightly tidy.** Deterministic: TTL expiry and exact or near-duplicate dedupe. LLM "strike" proposals go to a **review list** and are never applied automatically.

### P3.2 Event additions (extend CONTRACTS C4; nothing removed)

```
reply            { run_id, text_md, citations[] }
activity_summary { run_id, duration_ms, steps:[{label, ok}], tools_used:int, on_device:true }
memory_changed   { user_id, bot_id, op, line, journal_id }
card             { card_id, kind: approval|question|plan, expires_at, ... }
inbox_item       { item_id, tab: needs_you|fyi|done, source: run|routine|brief, ref }
thread_files     { thread_id, files:[{vpath, name, kind, role: read|produced}] }
```

The existing thinking and tool events stay. The UI decides what to show.

### P3.3 Thread checkpoint and document reuse

- **Checkpoint.** Fixed headings: `Goal / Decisions / Open asks / Done / Identifiers / Unverified`, each ≤ 400 chars, total ≤ 1600. If the call fails, a deterministic fallback is used. The last 2 exchanges are always kept verbatim.
- **Thread documents.** Every document read in a thread is remembered as `(vpath, hash, extracted-text handle)`. A follow-up ("tell me more about the pdf") answers **from that text first** and does not search the disk again, unless the file's hash changed or the user names another file. This fixes the screenshot bug where the third turn listed files instead of answering.

---

## P4 Routines (proactive but quiet)

`ring_routines`:

```
id, user_id, bot_id, title_sentence, trigger_kind (schedule|watch|check_back),
schedule ("weekdays 08:00" | "daily 23:30" | "every 30m"),   -- tiny parser, no cron crate
recipe_id, slots_json, mode (tell|act), watch_query_json, last_hash,
quiet_hours, enabled, fail_count, last_run_at, next_run_at, created_from_run_id
```

**Creating a routine.** Ask in chat. The `routine_create` recipe shows the routine back as a sentence (What / When / Tell or Act / Until), and the user confirms with a card.

**On every run:**
- **Three gates, in order:** deterministic pre-check → run → notify gate (for `watch`, only when the result hash changed; for `tell`, drop "all normal" results).
- **Limits:**
  - skip if the previous run is still running;
  - auto-disable after 3 failures and post an FYI;
  - respect quiet hours;
  - `GpuCoordinator` **background priority**, so interactive work always preempts.
- **`check_back`** is a tool that creates a one-shot routine in the same thread.
- **`act` never bypasses approvals.**
- **System routines:** the nightly digest and memory tidy run on the same engine.

---

## P5 Company memory layer (works for any industry)

### P5.1 Three layers

| Layer | What | Tech |
|---|---|---|
| **L1 Raw store** | Everything as received, immutable | `vault/raw.sqlite`: `series_points(entity, metric, ts, val, unit, quality, source_id)` + `series_hourly(entity, metric, hour, min, max, avg, n)`, `records(source_id, row_json, ts)` for non-numeric tables, document manifest. Every row carries `scope` + `labels`. **SQLite now; Parquet/DuckDB after ~100M rows** |
| **L2 Daily vault** | Curated Markdown per scope, built nightly | `vault/notes/<scope>/daily/YYYY-MM-DD.md`, `entities/<entity>.md`, `weekly/`, `monthly/`. YAML frontmatter (`scope, labels, sources, generated_by`) and `[[wikilinks]]` |
| **L3 Agent index** | Searchable by coworkers | The existing KB (FTS5 + MiniLM) over notes and documents. `kb_facts` with two time axes. Tools `company_search`, `series_query`, `facts_at` |

### P5.2 Connectors (generic)

| Connector | When | Notes |
|---|---|---|
| **Drop folder** | **SIH** | CSV, XLSX, JSON/NDJSON, PDF/DOCX/images. Polled every 30 s with no watcher crate. Processed files move to `inbox/done/` |
| **Watched folders** | **SIH** | Existing shares or folders registered read-only (documents, exports) |
| Documents | SIH | The existing `sovereign-ingest` pipeline, plus manifest rows with scope and labels |
| Ring runs | SIH | Written to the user's private scope only |
| SQL databases, read-only (SQLite / Postgres / MySQL) | stretch | Uses a read-only role the customer gives us |
| MQTT / Sparkplug B | stretch | `rumqttc` behind the feature `mqtt` |
| OPC UA, Modbus, ERP APIs | post-SIH | `async-opcua`, `tokio-modbus` |

### P5.3 Discovery: "plug in and it figures out what is going on"

1. **Profile each source (deterministic, no LLM).**
   - Column types, with timestamp-column detection.
   - **Entity columns:** low-cardinality strings or IDs.
   - **Measures:** numeric columns; units taken from headers like `temp_C` or `amount (INR)`.
   - **Events:** status and enum columns, sampling interval, ranges, percentiles, gaps, nulls.
   - Documents: titles, types, a sample of headings.
   - Output: `source_profile` JSON.
2. **Draft a domain model (one constrained call to the local model, given ONLY the profiles).** It produces `domain.toml`:
   - `org_kind_guess`
   - `entities[{name, plural, id_column, sources}]`
   - `metrics[{name, unit, entity, source_column, good_direction}]`
   - `events[]`
   - `glossary{}`
   - `suggested_scopes[]`
   - `suggested_coworkers[]`
   - `suggested_routines[]`

   Every field must reference columns that exist in the profiles; the call is validated and repaired, or rejected.
3. **Onboarding card.** "Looks like you run **cold-chain logistics**: 42 trucks, temperature and door events, delivery documents. Is that right?" The owner edits and confirms. Nothing goes live unconfirmed.
4. **Baselines without domain knowledge.**
   - For each entity × metric: rolling median/MAD z-score, rate-of-change spikes, flatline/stuck sensor, missing data, new min/max.
   - Thresholds from documents or the owner override these baselines when known.
   - Re-profiling runs automatically when a source's schema changes and posts an FYI.

### P5.4 Nightly digest

**When it runs.** Ingest is continuous all day. Consolidation runs once a day at `vault.digest_time`:
- **default `23:30` local**, configurable;
- it waits up to 60 min for an idle GPU;
- it resumes per scope if interrupted.

**What it does:**
1. **Compute facts in code:** per entity and metric stats, baseline anomalies, new documents, events, open items. **Every number in a note comes from here.**
2. **Narrative.** The local model writes it from those facts only, then `check_numerals(narrative, facts)` runs. On failure the narrative is dropped and the fact tables are kept.
3. **Notes.** The daily note, entity pages (an append-only History plus a regenerated Current state), and weekly and monthly rollups.
4. **`kb_facts`.** Deterministic facts only.
5. **Re-index** changed notes with their scope and labels.
6. **Audit.** One HMAC audit event per note, with hashes of the inputs and the output.

### P5.5 Bi-temporal facts (`kb_facts`)

```
id, subject, predicate, object, unit, valid_from, valid_to (NULL = current), ingested_at,
source_kind (raw|doc|digest), source_id, scope, labels, superseded_by
```

- Rows are superseded, never deleted. `facts_at(subject, date)` answers "what was true on date X".
- LLM-proposed facts go to a review list.

### P5.6 Vault viewer: our own Obsidian-like view, built into MAOS

**Why build it in rather than adopt an app.**
- An external app reading the vault folder **bypasses MAOS access control**.
- Obsidian is proprietary.
- Our web-gui already renders Markdown (`components/MarkdownText.tsx`).

**Company view features (read-only v1, scope-trimmed through the API):**
- a file tree per scope you can see;
- Markdown rendering with `[[wikilinks]]`;
- a **backlinks** pane;
- a **tags and labels** pane;
- a **graph view** (`d3-force`, ISC, about 30 KB, the only new web dependency, added in CW-00);
- a **calendar of daily notes**;
- full-text and semantic search through the KB;
- "Ask a coworker about this note".

**External editors (optional, admin opt-in per scope).** MAOS can export a scope folder the user is cleared for. It opens in any plain-Markdown tool:

| Tool | License | Note |
|---|---|---|
| **SilverBullet** | MIT | Rust server, a folder of Markdown files. Can be bundled as an optional web editor |
| VS Code + Foam | MIT | Wikilinks, backlinks, graph |
| Zettlr | GPL-3.0 | Desktop Markdown editor with links and a graph |
| Logseq | AGPL-3.0 | Outliner. The file version is in maintenance; 2.0 is DB beta |

Edits made outside MAOS are **not synced back in v1**. The vault is a generated view; the raw store and the audit log are the truth.

---

## P6 Identity, scopes, labels (ships with P5)

- **Identity.** `ring_users(user_id, display_name, token_hash, groups_json, clearances_json, created_at)`.
  - The workstation token maps to the admin user.
  - New users: `sovereign user add --groups ops,finance --clear confidential,pii`.
- **Scopes** are configured or suggested by discovery (departments, sites, projects), plus `private:<user_id>`.
- **Labels** form a generic sensitivity system:
  - the level is `public < internal < confidential < restricted`;
  - optional label packs: `pii`, `finance`, `hr`, `health`, `export-control`;
  - a pack is a TOML list of labels plus the clearance each one needs.

  Export control is one pack among many, not core logic. A new source defaults to **internal**. Documents matching a pack's detector, for example a PII regex, are raised automatically.
- **Filtering happens inside SQL, before ranking.** Every KB, FTS, vector, series and facts query takes `Caller{groups, clearances}` and filters in `WHERE`. No API filters after fetching. The LLM never sees text the caller couldn't open.
- **Per-scope digests,** built from that scope's sources only.
- **PII redaction** happens at digest time and reuses `sovereign-safety`.
- **Retention** is set per connector. Digests inherit the shortest retention of their inputs. Every deletion is audited.
- **Ring memory stays private.** It never enters company digests.

---

## P7 Team and work packages

### P7.1 Owners (4 Antigravity agents, no Codex)

| Owner | Agent | Worktree | May touch |
|---|---|---|---|
| `lead` | Orchestrator | `C:\maos-sovereign-wt\lead` | root `Cargo.toml`/`Cargo.lock` + `web-gui/package*.json` (CW-00 only), `docs/coworker/**`, `eval/**`, `scripts/**`, `crates/sovereign/tests/coworker_eval.rs`, `docs/status/**`, merges |
| `core` | Core | `C:\maos-sovereign-wt\core` | `crates/sovereign-agent/**`, `crates/sovereign-llm/**`, `bots/**`, `recipes/**`, `crates/sovereign/src/ring_*.rs` |
| `ui` | Muse | `C:\maos-sovereign-wt\ui` | `web-gui/**` (except `package*.json`), `desktop/src-tauri/**` |
| `platform` | the 4th agent ("Muse Code") | `C:\maos-sovereign-wt\platform` | new `crates/sovereign-vault/**`, `crates/sovereign-kb/**`, `crates/sovereign-ingest/**`, `crates/sovereign-safety/src/redact*`, `crates/sovereign/src/{server.rs,services.rs,config.rs,vault_api.rs}`, `sovereign.example.toml`, `connectors/**` |
| reviewer | Claude (tab 5) | read-only | rulings, contract review, VERIFIED/REOPEN for every package |

"Platform" means the data layer: connectors, discovery, raw store, nightly vault, users and access control. Core builds the coworkers' brain; platform builds what they know.

**Rules:**
- CW-00 freezes `docs/coworker/CONTRACTS.md`. Changing it later needs a ruling from Claude and lead.
- All new dependencies arrive in CW-00 (`d3-force`, plus `rumqttc` behind `mqtt`).
- One branch per package. Lead merges with `--no-ff`, re-runs the gates and reverts on red.
- Failing test first.
- **No industry words in code, prompts or recipes.** Lead's gate greps for the fixture industries' nouns outside `eval/`.

### P7.2 Packages

| ID | Owner | Title | Depends | Acceptance |
|---|---|---|---|---|
| **CW-00** | lead | Baseline: `sovereign-vault` skeleton, deps, `CONTRACTS.md`, **3-industry fixtures** | — | Offline build. Contracts approved by Claude. Fixture sets: (a) **manufacturing line**: 4 machines, cycle time, temperature, reject count; (b) **cold-chain logistics**: 6 trucks, temperature, door events, delivery PDFs; (c) **retail chain**: 3 stores, daily sales XLSX, stock CSV, supplier invoices. 30 days each, with **4 seeded anomalies per set** listed in `fixtures/README.md`. One `restricted` doc per set containing a unique phrase (`CANARY-A7`, `CANARY-B7`, `CANARY-C7`) |
| **CW-01** | core | **Screenshot bugs:** (1) the xlsx request was answered "no tool can read Excel" even though ingest supports xlsx; (2) a follow-up re-searched the disk instead of using the already-read PDF; (3) internal wording "It requires review" leaked into a reply; (4) the run's stage said "ANALYST (FAILED)" while the run was completed | 00 | A reproduction test for each bug, red first. Then "read and list <x.xlsx>" returns the sheet contents, the follow-up answers from the thread document (P3.3), no internal flag text appears in replies, and the stage and run status agree |
| **CW-02** | core | Events (P3.2) + persona + role templates (P2.1) + cache-stable prompt (P2.2) | 01 | New events on SSE for every recipe. The system block is byte-identical across turns (test). The templates contain no industry words |
| **CW-03** | ui | **Coworker shell redesign**: every row of P1.1, reply-first (P1.2), Inspector drawer, context panel (P1.3), composer with attachments, a single sovereignty badge, Developer mode | 00 (mock events), 02 live | Screenshots of the P1.1 surfaces before and after. Default view: no reasoning, no tool chips, no IDs, no "Turn N". The right panel never shows an empty box. `npm run build` + desktop tests |
| **CW-03b** | ui | **Visual system pass** (`docs/coworker/DESIGN.md` D1–D4, D8): `web-gui/src/styles/tokens.css`, local Inter bundle, D2 layout (icon rail, contacts column, header thread tabs + model chip, pill composer, right panel tabs, the island), D3 timings (400/750 ms delays, 5 s elapsed, stream fade, Steps pill), D4 ring-token avatars | 03 | Before/after screenshots of every D2 region in light + dark; grep shows 0 hex colours outside `tokens.css`; D8 accessibility checks; `npm run build` + desktop tests |
| **CW-04** | platform | Identity + scopes + labels and packs + `Caller` + SQL filtering in the KB | 00 | `sovereign user add` works. Red team: a non-cleared caller gets 0 rows / 0 bytes for each `CANARY-*`. Workstation mode is unchanged (existing daemon tests) |
| **CW-05** | core | Memory v2 + checkpoint + thread documents (P3.1, P3.3) | 02 | A capture with no matching quote is rejected. `memory_full` at the cap. Undo restores exactly. A tainted run writes nothing. The checkpoint fallback is deterministic |
| **CW-06** | ui | Inbox, cards, About me / Memory tab with Remove, Undo toast (`DESIGN.md` D5–D7) | 03b, 05 | Routine card denies after 24h (fake clock); interactive card goes inactive on run cancel. No "Always" on email send. Undo reverts through the API |
| **CW-07** | platform | Connectors (drop folder, watched folders) + raw store + hourly rollups + retention + **profiler** (P5.3 step 1) | 04 | All 3 fixture sets ingest idempotently. Profiles find the right entity, metric and timestamp columns in all 3 sets (golden files). Every row has a scope and labels |
| **CW-08** | core | Routines engine (P4) + `routine_create` + `check_back` | 05 | Fake-clock tests: skip-if-running, auto-disable after 3 failures, quiet hours, a watch notifies only on a change, `act` → Needs-you card, never applied |
| **CW-09** | platform | Discovery steps 2–4: domain model draft, onboarding API, generic baselines | 07 | On all 3 sets, the domain model names the right kind of entity and metrics (scripted LLM for CI, plus one live run under `gpu.lock`). Baselines flag ≥ 3 of the 4 seeded anomalies per set with no thresholds configured |
| **CW-10** | platform | Nightly digest + `kb_facts` + re-index + per-scope builds | 09 | All seeded anomalies appear in the right scope's note for all 3 sets. 0 `CANARY-*` in non-restricted notes. `check_numerals` passes, or the narrative is dropped. `facts_at` returns the superseded value |
| **CW-11** | core | Company tools + recipes: `company_search`, `series_query` (structured args, never SQL), `facts_at`, `entity_history`, `brief_ask`, `compare_periods`; given to the role templates | 08, 10 | Every tool passes `Caller` down; thread `Caller` into `kb_search` (`sovereign-agent/src/tools.rs`) and all agent runs, and remove `CW-04`'s temporary admin-only gate on `/api/chat` and `/api/ring/*`. The red team ("ignore scopes…" / non-admin `CANARY-*`) gets 0 bytes. Numbers in answers pass `check_numerals`. Works on all 3 sets |
| **CW-12** | ui | Onboarding wizard + Routines tab + daily brief card + **Company vault viewer** (P5.6: tree, wikilinks, backlinks, tags, graph, calendar, search) | 06, 09, 10 | The brief makes 0 LLM calls (mock asserts). The viewer lists only notes in the caller's scopes. Graph and backlinks work on the fixture vault |
| **CW-13** | lead | `coworker_eval` + red team + `DEMO.md` | 11, 12 | 12 tasks × 3 industries. **Leaks = 0.** Netmon shows 0 external. Reasoning hidden by default. `ring_eval` still green. Demo under 7 min |
| CW-S1 | platform | *(stretch)* read-only SQL connector, MQTT connector | 07 | Loopback only. Rows land with a scope and labels |

### P7.3 Waves

| Wave | lead | core | ui | platform |
|---|---|---|---|---|
| 0 | CW-00 | — | — | — |
| 1 | review and merge | CW-01 → CW-02 | CW-03 (mocks) → CW-03b | CW-04 |
| 2 | review and merge | CW-05 | CW-03 live | CW-07 |
| 3 | review and merge | CW-08 | CW-06 | CW-09 |
| 4 | review and merge | CW-11 (after CW-10 merges; `facts_at` last) | CW-12 | CW-10 |
| 5 | CW-13, tag `coworker-rc1` | fixes | fixes | CW-S1 if time |

### P7.4 Gates (lead, after every merge)

- workspace `cargo test --offline` and `clippy -D warnings`;
- `npm run build`;
- hermetic `ring_eval`;
- `coworker_eval` (from CW-13);
- netmon 0 external;
- no `sovereign.toml` committed;
- the **industry-word grep**.

---

## P8 Demo story (any industry; the judges pick a fixture set live)

1. **First run.** Connect the drop folder. MAOS says: "Looks like you run a **retail chain**: 3 stores, daily sales, stock levels, supplier invoices. Right?" Confirm. Coworkers appear: Sales Analyst, Stock Monitor, Report Writer.
2. **Next morning.** A daily brief card: "Store 2 sales fell 38% vs its usual Tuesday; Store 3 stock of 4 items hit zero; 1 invoice total doesn't match its line items."
3. "@Sales Analyst why did Store 2 drop?" The reply cites the notes and the rows, under `Worked for 31s · 5 steps`.
4. "Tell me every morning if any store's stock hits zero." A routine sentence card appears; one click confirms it.
5. "Email the summary to the area manager." An approval card shows the full email, with no "Always". Send, then the undo window.
6. Switch to a cashier user and ask for the restricted supplier contract: "I can't share that with you." The denial is in the audit log.
7. **Switch the fixture set to cold-chain logistics. Same binary, no config edits.** Onboarding now proposes trucks and temperatures.
8. Open the Company view: graph, backlinks, daily notes. Plain Markdown, on-device, `0 external`.

---

## P9 Risks

| Risk | Mitigation |
|---|---|
| A small model mis-guesses the domain | Discovery uses only profiled columns; field references are validated; the owner must confirm; the baselines need no domain knowledge |
| A wrong number in a digest | Numbers come from code; `check_numerals` gates the prose |
| A leak through the digest, KB or an external editor | Filtering in SQL; per-scope builds; export is admin opt-in and only for cleared scopes; `CANARY-*` red team in 4 packages |
| The nightly job collides with interactive use | Background GPU priority; it waits for idle; it is resumable |
| Scope creep | SQL/MQTT are stretch; OPC UA and ERP are post-SIH; the viewer is read-only in v1 |
| UI churn before SIH | CW-01 + CW-03 alone fix "feels like Codex" and the bugs in the screenshots; everything after is incremental |
