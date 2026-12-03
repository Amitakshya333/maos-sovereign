# D1 — MAOS Ring Architecture

Ring is an autonomous office agent that runs inside the existing MAOS Sovereign daemon. One prompt in; a plan, tool calls, approvals, a result and an undo out. Everything runs on the device with the models already shipped.

Wire formats are in [CONTRACTS.md](CONTRACTS.md). This file explains the parts, the data flow, and why each choice was made.

Contents: [A1 Ground truth](#a1-ground-truth-what-exists-today) · [A2 Shape](#a2-the-shape-of-the-design) · [A3 Components](#a3-components-and-where-they-live) · [A4 One task end to end](#a4-one-task-end-to-end) · [A5 Deployment modes](#a5-two-deployment-modes-one-code-path) · [A6 Checkpoints, crash recovery, undo](#a6-checkpoints-crash-recovery-undo) · [A7 Speed](#a7-speed) · [A8 Decisions](#a8-decisions-and-rejected-alternatives) · [A9 Prior notes](#a9-prior-architecture-notes-agree-or-overrule) · [A10 Capability map](#a10-capability-map)

---

## A1 Ground truth: what exists today

Read from the repo on 2026-12-03, `main@5a5bf60` plus 20 uncommitted files (listed in RISKS.md R-A1).

| Fact | Source |
|---|---|
| Agent loop: max 8 steps, one model role per run, deliverable nudges (max 2), one malformed-tool retry, native tool calling with a text-extraction fallback | `crates/sovereign-agent/src/loop_runner.rs` |
| **Exactly 8 tools:** `kb_search`, `read_file`, `write_file`, `run_sandbox`, `make_xlsx`, `make_docx`, `make_pptx`, `verify_calculation`. There is **no** image-description tool; vision is reached by routing the whole run to the vision role | `tools.rs` `ALL_TOOL_NAMES` |
| Approvals: in-memory `ApprovalHub`, 300 s timeout; risk `low` for `make_*`, `medium` for `write_file`, `high` for `run_sandbox` and unknown names | `approval.rs`, `tools.rs` `consequential_risk` |
| A chat run lives only while its SSE connection is open (`CancelOnDrop`) | `server.rs` `post_chat` |
| Path confinement to one root plus deny roots; rejects `..`, symlinks, UNC, cross-drive, ADS | `paths.rs` |
| `json_schema` response format is implemented in the client but the loop does not use it | `sovereign-llm/src/client.rs:57,234` |
| No `cache_prompt` in request bodies; `--parallel` from config (1); `--jinja` on | `client.rs`, `supervisor.rs` |
| One daemon bearer token; **no per-user identity**; audit events carry no user | `server.rs`, `loop_runner.rs` |
| Ingest reads txt, md, csv, json, log, images (OCR), pdf. **No docx or xlsx reading** anywhere | `sovereign-ingest/src/pipeline.rs:104-106` |
| SQLite is used only by `sovereign-kb` (`rusqlite 0.32`, bundled) | `Cargo.toml` files |
| Netmon flags any non-loopback remote of the daemon process tree. No netmon on macOS | `sovereign-netmon/src/lib.rs` |
| Desktop shell: Tauri 2.12, **no plugins, no tray, no commands**, one window created in code that loads the daemon URL `http://127.0.0.1:7341/?token=…` | `desktop/src-tauri/src/main.rs` |
| Web GUI: React 18, hash routing with plain state, SSE parsed by hand from `fetch`, no tests | `web-gui/src` |
| TUI: `console` crate with hand-written ANSI; HTTP client with an SSE decoder; embedded-daemon mode | `crates/sovereign/src/tui` |
| `sovereign chat` runs the loop **in-process**, not through the daemon | `main.rs` `cmd_chat` |
| CI: fmt, clippy, test on 3 OSes; web-gui build on 3 OSes; **no desktop job** | `.github/workflows/ci.yml` |
| Only `.ps1` scripts exist | `scripts/` |

Measured numbers (not estimates):

| Number | Value | Source |
|---|---|---|
| Live battery | 19/20 pass; failure `16_calc_warning` hit `max_steps` | `C:\maos-sovereign-wt\live_battery_results.csv` |
| Warm rehearsal | 63.01 s and 62.61 s | `demo_rehearsal_timings.csv`, 2026-11-26 |
| xlsx chat prompt | 6.4–6.8 s | same |
| docx chat prompt | 19–20 s | same |
| VRAM, reasoning model resident | 5400–5518 MB of 8188 | `docs/status/lead.md:19-20`, `MORNING_REPORT.md:50` |
| VRAM peak in rehearsal (vision loaded) | 7364 MB | `demo_rehearsal_timings.csv` |
| llama-server build | `b12681`, CUDA | `docs/ASSETS.md` |

---

## A2 The shape of the design

```mermaid
flowchart TD
  subgraph Clients["Clients (no model, no data)"]
    OV["Ring overlay\n(2nd Tauri window)"]
    WS["Ring workspace view\n(web-gui)"]
    CLI["sovereign ring\n(CLI, TUI tab)"]
  end

  subgraph Daemon["sovereign daemon (existing process)"]
    API["ring_api.rs\n/api/ring/* + SSE replay"]
    RT["Router\nrules → recipe | planner | chat"]
    PL["Plan builder\nrecipe template or constrained plan call"]
    EX["Executor\nstep loop · checkpoints · taint · pins"]
    POL["Policy\ntiers · pins · mail rules"]
    AP["ApprovalHub (existing)"]
    TL["Ring tools\nfiles · extract · mail · agents"]
    OLD["Existing 8 tools\n(unchanged)"]
    CHAT["run_agent_loop (existing)\nchat route + untouched /api/chat"]
    ST[("ring.sqlite\nruns · events · journal · memory · drafts")]
    AUD["HMAC audit (existing)"]
    LLM["GpuCoordinator → llama-server\n7B Q4, json_schema on every Ring call"]
  end

  subgraph Host["File host"]
    FH["LocalFileHost (workstation)\nRemoteFileHost (organisation, post-SIH)"]
    Q["quarantine dir"]
  end

  MAIL["Org SMTP host / Mailpit\n(allow-listed, loopback in the demo)"]

  OV & WS & CLI --> API --> RT --> PL --> EX
  EX --> POL --> AP
  EX --> TL --> FH --> Q
  TL --> OLD
  TL --> MAIL
  RT --> CHAT
  EX <--> ST
  EX --> AUD
  PL & EX & TL --> LLM
```

Five ideas carry the whole design:

1. **Ring is a mode of the daemon, not a new system.** New module `ring` in `sovereign-agent`, new route file in `sovereign`. No new crate, no new process except the optional mail sink.
2. **A recipe is a plan template.** The router picks a recipe by rules; code instantiates its steps; the model only fills named slots. When no single recipe fits, the model picks a short sequence of recipes and tools from an `enum`. One executor runs both.
3. **The model never calls a tool.** It only returns JSON under a schema: a plan, slot values, or the missing arguments of one step. File and message arguments are `enum`s of handles that exist. A malformed or invented call cannot be expressed.
4. **Targets are pinned before untrusted content is read.** Recipients and source/destination roots are bound from the user's prompt at plan time. File text and email bodies can change wording, never where things go.
5. **Every side effect is preview → approve → apply → journal → undo.** File ops are never destructive: "trash" is a move into a quarantine directory.

---

## A3 Components and where they live

### New code

| Component | File | Responsibility |
|---|---|---|
| Types | `crates/sovereign-agent/src/ring/types.rs` | `Plan`, `PlanStep`, `RingEvent`, `Effect`, `Tier`, `Taint`, `RunStatus`, `RunState` (handles, tables, facts, pins) |
| Roots | `ring/roots.rs` | `RingRoots`: named roots, VPath parse and resolve by calling `paths::resolve_confined_*_with_deny` |
| Store | `ring/store.rs` | `RingStore` over `rusqlite`: migrations, runs, events, journal, memory, contacts, drafts |
| File host | `ring/filehost.rs` | `trait FileHost` + `LocalFileHost`: list, search, stat, hash, read, apply one op, undo one op |
| File ops | `ring/fsops.rs` | Host-independent: build an op batch (dry run, conflicts), apply with journal, undo, reconcile after a crash |
| Policy | `ring/policy.rs` | Effect → tier, taint rules, pin checks |
| Tools | `ring/tools.rs` | Catalogue: schema, effect, dispatcher. Falls through to `execute_tool_call_with_evidence` for the reused tools |
| Recipes | `ring/recipe.rs` | Load and validate TOML, match, template refs |
| Router | `ring/router.rs` | Deterministic route decision |
| Model calls | `ring/llmcalls.rs` | The seven constrained calls of CONTRACTS C8, prompts, dynamic enums |
| Executor | `ring/executor.rs` | Run loop, checkpoints, approvals, events, cancel, resume |
| Verifier | `ring/verify.rs` | Fact placeholders, numeral check |
| Mail | `ring/mail.rs` | `trait MailTransport`, `trait MailReader`, `MailPolicy`, drafts, mail tools |
| Delegation | `ring/delegate.rs` | `ask_agent`: child run, budgets, report |
| Memory | `ring/memory.rs` | Retrieval (top 5 by word overlap), save, contacts |
| Extraction glue | `ring/extract.rs` | `trait DocExtractor`, `extract_fields`, `extract_table`, `read_document`, `table_to_xlsx` |
| HTTP | `crates/sovereign/src/ring_api.rs` | Routes of CONTRACTS C3, SSE replay + live tail |
| CLI | `crates/sovereign/src/ring_cli.rs` | `sovereign ring` |
| Mail back ends | `crates/sovereign/src/ring_mail.rs` | `lettre` SMTP transport, Mailpit HTTP reader, Mailpit child-process supervisor |
| Extractor back end | `crates/sovereign/src/ring_extract.rs` | `DocExtractor` implemented over `IngestPipeline` |
| Document reading | `crates/sovereign-ingest/src/extract.rs` | `ExtractedDoc` for pdf, image, docx, xlsx, csv, text; table heuristics |
| Recipes | `recipes/*.toml` | The 17 recipes of CONTRACTS C7 |
| GUI | `web-gui/src/ring/**` | Overlay, workspace view, cards, client (GUI.md) |
| Shell | `desktop/src-tauri/src/main.rs`, `capabilities/ring.json` | Second window, global shortcut, tray, notification, single instance |
| Eval | `crates/sovereign/tests/ring_eval.rs`, `eval/ring/**`, `scripts/ring-eval.ps1`, `.sh` | EVAL.md |

### Existing code that changes (small, additive)

| File | Change |
|---|---|
| `crates/sovereign-agent/src/lib.rs` | `pub mod ring;` |
| `crates/sovereign-agent/Cargo.toml` | `rusqlite` (same version and feature as `sovereign-kb`), `dirs`, `regex`, `toml`, `zip`, `chrono` |
| `crates/sovereign/src/config.rs` | parse `[ring]`, `[ring.roots]`, `[ring.mail]` into `SovereignConfig.ring` |
| `crates/sovereign/src/services.rs` | build `RingRuntime` when enabled |
| `crates/sovereign/src/server.rs` | `AppState.ring: Option<Arc<RingRuntime>>`; nest the ring router; `post_approval` accepts `edits` and `exclude_ops` |
| `crates/sovereign/src/main.rs` | `Ring` subcommand |
| `crates/sovereign/src/tui/*` | a Ring tab |
| `crates/sovereign-llm/src/client.rs`, `config.rs`, `supervisor.rs` | `cache_prompt`, optional draft model flags |
| `crates/sovereign-ingest/src/pipeline.rs`, `lib.rs`, `Cargo.toml` | expose extraction; `calamine`, `zip`, `quick-xml` |
| `crates/sovereign-safety/src/key_protect.rs` | two public functions to seal and open an arbitrary secret (reuses the DPAPI code) |
| `bots/*.toml` | new key `ring_tools` per bot |
| `sovereign.example.toml` | commented `[ring]` block, `enabled = false` |

### Existing code that must **not** change

`loop_runner.rs`, the 8 tool executors and schemas in `tools.rs`, `approval.rs`, `paths.rs`, `sovereign-types` structs, the `/api/chat` handler, `scripts/demo-rehearsal.ps1` battery cases. The `demo-rc4` behaviour is frozen behind `ring.enabled = false`.

### New dependencies (each justified in one line)

| Crate | Where | Why it is not "a few lines" |
|---|---|---|
| `rusqlite 0.32` (`bundled`) | `sovereign-agent` | Already compiled for `sovereign-kb`; crash-safe journal needs transactions |
| `dirs` | `sovereign-agent` | Desktop/Downloads/Documents on Windows Known Folders (OneDrive redirect), XDG user-dirs and macOS without `unsafe` FFI in a `forbid(unsafe_code)` crate |
| `lettre` (`builder`, `smtp-transport`, `tokio1-native-tls`) | `sovereign` | SMTP with STARTTLS/AUTH plus correct MIME and header encoding for attachments |
| `calamine` | `sovereign-ingest` | xlsx cell parsing: shared strings, number formats, dates, multiple sheets |
| `zip`, `quick-xml` | `sovereign-ingest`, `sovereign-agent` (`zip` only) | Already used by `sovereign-office`; docx text and `archive_files` |
| `tauri-plugin-global-shortcut`, `-notification`, `-single-instance` | `desktop/src-tauri` | Official Tauri plugins for hotkey, OS notification, argv forwarding |
| Mailpit binary (optional asset, not a crate) | model pack | SMTP sink + inbox web UI for the demo; SHA-256 pinned like `llama-server` |

None of these opens a network connection by itself. `lettre` connects only to the configured, allow-listed SMTP host.

---

## A4 One task end to end

Prompt, typed in the overlay:

> Organize the files in Downloads into project folders on my Desktop, extract the totals from the invoices into a spreadsheet, and email the summary to my supervisor.

| # | What happens | Code | Events |
|---|---|---|---|
| 1 | Overlay sends `POST /api/ring/runs`. Daemon inserts a `ring_runs` row, spawns the executor task, returns `run_id`. Overlay opens the events stream | `ring_api.rs`, `executor.rs` | `run_started` |
| 2 | **Route.** Safety refusal check (existing `restart_or_certification_refusal`). Three recipes match by regex and the prompt has conjunctions → route `planner` | `router.rs` | `route` |
| 3 | **Plan call** (C8.1). `use` enum = `file_organize`, `extract_to_xlsx`, `email_compose` + the family tools. Model returns three steps | `llmcalls.rs` | — |
| 4 | **Pinned slots** (C8.2, phase 1) for each recipe instance, with only the prompt in context: `a.source = downloads:/`, `a.dest = desktop:/Projects`, `b.source = downloads:/`, `c.to = "my supervisor"`. Code resolves "my supervisor" through memory fact `supervisor` → `contacts_lookup` → `priya.nair@plant.local`, checks the domain allow-list. Pins are stored in the plan | `llmcalls.rs`, `memory.rs`, `policy.rs` | `plan` |
| 5 | Plan card appears. Read-only steps start at once | — | `checkpoint` |
| 6 | `a.scan` `search_files` → 14 file handles. `a.existing` `list_dir` | `tools.rs`, `filehost.rs` | `step_started`, `tool_call`, `step_result` (taint `names`), `checkpoint` |
| 7 | `a.move` **args call** (C8.3): model returns `groups`, each file an `enum` handle, each `folder` a name. Code builds the op batch: 3 `mkdir`, 14 `move`, 1 conflict renamed. Pin check: every `to` is under `desktop:/Projects` | `llmcalls.rs`, `fsops.rs`, `policy.rs` | `tool_call` |
| 8 | **Approval** tier `confirm`, `file_ops` preview. Overlay shows the diff. User presses Allow | `executor.rs`, `ApprovalHub` | `approval_required`, `approval_resolved` |
| 9 | Journal row + 17 ops inserted `pending`; each op applied and marked `done`; audit `ring_journal_applied` | `fsops.rs`, `store.rs` | `step_result`, `undo_available`, `checkpoint` |
| 10 | Other slots of instance `b` (phase 2): `fields = invoice_no, vendor, date, total`, name filter `invoice`. `b.scan` finds 5 invoices — at their **new** paths, because handles follow moves | `llmcalls.rs` | `step_started`… |
| 11 | `b.extract` runs as a delegation to `analyst`: per file, extract text (pdfium or OCR on CPU), one constrained call (C8.4), code verifies each quote. Table `t1`, facts `t1.count`, `t1.sum.total` | `delegate.rs`, `extract.rs`, `ring_extract.rs` | `delegation` started, `step_result` (taint `content`), `delegation` finished |
| 12 | `b.xlsx` `table_to_xlsx` → artifact. Tier `none` | existing `OfficeWriter` | `artifact` |
| 13 | `c.draft` args call on `email_draft` for `subject` and `body`, with facts listed. Code substitutes placeholders, runs the numeral check, attaches the xlsx artifact, runs the mail policy and the secret scan | `mail.rs`, `verify.rs` | `verifier` |
| 14 | `c.send`: approval tier `strict`, `email` preview with the taint banner. User edits one word, presses Send. Edited text re-checked | `executor.rs`, `mail.rs` | `approval_required`, `approval_resolved` |
| 15 | Draft `queued`; 10 s undo window; then SMTP to `127.0.0.1:1025`; audit `ring_mail_queued`, `ring_mail_sent` | `ring_mail.rs` | `undo_available`, `step_result` |
| 16 | Summary rendered from recipe `finish` templates; run `completed` | `executor.rs` | `notify`, `done` |
| 17 | Later the user clicks **Undo** on the file batch: reverse ops run in reverse order with precondition checks | `fsops.rs` | (HTTP response) |

Model calls for this run: 1 plan + 3 pinned-slot + 2 other-slot + 1 move args + 5 extract + 1 draft args = **13 calls**, all short and schema-constrained. Time estimate on the 4060: 60–75 s of machine time (**estimate**; RING-22 measures it).

---

## A5 Two deployment modes, one code path

| | Workstation (SIH demo) | Organisation (post-SIH) |
|---|---|---|
| Daemon, models, KB, mail, audit | this machine | one GPU server |
| UI | this machine | thin clients (desktop app, CLI, phone web app over self-hosted Headscale, campus only) |
| File tools act on | this machine | the **employee's** machine |
| User identity | `local:<os user>`, one daemon token | `org:<login>`, per-user token (`ring_users`) |
| `FileHost` | `LocalFileHost` | `RemoteFileHost` (CONTRACTS C11) |
| Config | `ring.mode = "workstation"` | `ring.mode = "organisation"` |

The only switch is which `Arc<dyn FileHost>` the `RingRuntime` holds:

```rust
#[async_trait]
pub trait FileHost: Send + Sync {
    /// Named roots this host offers. Absolute paths never leave the host.
    async fn roots(&self) -> Result<Vec<RootInfo>>;
    async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> Result<Vec<FileMeta>>;
    async fn search(&self, q: &SearchQuery) -> Result<SearchOutcome>;
    async fn stat(&self, path: &VPath) -> Result<Option<FileMeta>>;
    async fn hash(&self, path: &VPath) -> Result<String>;
    /// Bytes for extraction. Caller states a cap; host enforces its own lower cap too.
    async fn read(&self, path: &VPath, max_bytes: u64) -> Result<Vec<u8>>;
    /// Apply exactly one journaled op. Returns what actually happened.
    async fn apply(&self, op: &FileOp) -> Result<OpOutcome>;
    /// Reverse exactly one applied op, after checking its precondition.
    async fn undo(&self, op: &AppliedOp) -> Result<OpOutcome>;
}
```

Everything above this trait (planning a batch, conflicts, journal, approvals, audit) is shared. Phones have no `FileHost`: file recipes return `root_unavailable` there, mail and KB recipes work.

---

## A6 Checkpoints, crash recovery, undo

**Checkpoint.** After each step the executor writes, in one SQLite transaction: the step's events, the updated plan, and `state_json` (handles, tables, facts, taint, slot values). Then it emits `checkpoint`.

**Background runs.** A run is a tokio task owned by the daemon. Clients attach and detach freely; the event log replays from any `seq`.

**Crash or kill.** At next daemon start:

1. Runs in `running`/`waiting_approval` → `interrupted`; audit `ring_run_interrupted`.
2. Journals in `pending` are reconciled per op:

   | Observed on disk | Op becomes |
   |---|---|
   | source exists, destination missing | `pending` → left as not done (`failed`, error `interrupted`) |
   | source missing, destination exists with the journaled size and SHA-256 | `done` |
   | both exist (copy fallback was mid-way) | destination removed if its hash differs from the journal, op `failed`; if hashes match, source kept, op `failed` with error `interrupted_after_copy` and the destination removed. Nothing is ever lost: the source is deleted only after the destination is verified |
   | neither exists | `failed`, error `missing` — reported to the user in plain words |

3. Drafts in `queued` → `cancelled`.
4. The clients show "1 interrupted run". `POST …/resume` continues from the first unfinished step. A step that was waiting for approval asks again. Resume is never automatic.

**Move primitive.** `rename`; on a cross-device error, copy → fsync → verify SHA-256 → remove source. Used for moves between roots and into quarantine.

**Undo.** Reverse order. Preconditions per op:

| Op | Undo | Precondition, else `undo_conflict` for that op |
|---|---|---|
| `move`, `rename` | move back | destination still has the journaled size and SHA-256; original path is free |
| `copy` | move the copy to quarantine | copy still has the journaled SHA-256 |
| `mkdir` | remove directory | directory is empty |
| `trash` | move back from quarantine | original path is free |
| `archive` | quarantine the zip; restore originals if they were removed | zip hash unchanged |
| email `queued` | cancel | still inside the send window |

A partial undo reports exactly which ops were not reversed and why. The journal becomes `undo_partial`.

**Retention.** Quarantine files and journals older than `undo_retention_days` are purged at daemon start; the journal becomes `expired`. This is the only place Ring deletes user data, and only data the user already asked to trash.

---

## A7 Speed

| Lever | Decision |
|---|---|
| Prompt caching | Add `"cache_prompt": true` to every request body. Each call kind has a constant `system` message so the prefix is reused. Verify the field is accepted by build `b12681` in RING-18 |
| Fewer tokens | Constrained JSON has no prose; the plan call is ≤ 400 tokens, slot calls ≤ 300 |
| No model swap | Ring uses the **reasoning** role for every call. The code model is never loaded by Ring. The vision model loads only when a step needs an image that OCR could not read **and** the step is delegated to `inspector` |
| OCR and embeddings | Stay on CPU, as today |
| `--parallel` | Stays 1. `-c 8192` is shared across slots, so 2 slots would give 4096 tokens each and break the docx and email calls. Revisit only with a bigger GPU profile |
| Speculative decoding | Optional `draft_model_path` (Qwen2.5-0.5B Q4). Keep only if RING-18 measures ≥ 1.25× tokens/s on the eval's `files` subset **and** VRAM peak with the reasoning model stays ≤ 6.6 GB. Otherwise leave the key empty |
| Perceived speed | Read-only steps start before the user finishes reading the plan card; every step streams a line |

---

## A8 Decisions and rejected alternatives

| # | Decision | Rejected | Reason |
|---|---|---|---|
| 1 | Module inside `sovereign-agent` | New crate `sovereign-ring` | Ring needs the same deps and types as the agent crate; a crate boundary adds wiring and no isolation |
| 2 | Separate `ring.sqlite` | Tables in `kb.sqlite` | The KB can be rebuilt; the undo journal cannot. Different lifecycles |
| 3 | JSON under a schema for every model output | Native tool calling (today's loop) | Native calls can be malformed or name absent files; the loop already needs a retry and a text fallback for that |
| 4 | Recipes are plan templates; planner picks from an `enum` | Free ReAct loop as the main path | A 7B model follows a fixed sequence far more reliably than it invents one; the measured battery failure was a `max_steps` wander |
| 5 | Arguments filled per step, late | Full plan with all arguments up front | Later arguments depend on earlier results (which files exist); late filling lets `enum`s reflect reality |
| 6 | Handles for files, messages, tables | Paths typed by the model | No typos, no invented paths, no absolute paths in prompts, fewer tokens |
| 7 | Quarantine directory under `data_dir` | OS recycle bin | Restoring from the OS bin programmatically differs per OS and is not possible on macOS without scripting Finder; quarantine is one code path and is outside every root the agent can read |
| 8 | Background runs with a replayable event log | Run tied to the SSE connection (today's chat) | Overlay hides, CLI pipes close, crashes happen; the run must survive |
| 9 | Existing `/api/chat` loop untouched; Ring's chat route calls it | Rewrite the loop on the new executor | The 19/20 battery is tied to that loop; do not break the demo |
| 10 | Mailpit as the demo mail server; read through its HTTP API | hMailServer + a mail client; Stalwart; own SMTP sink | One static binary gives SMTP and an inbox UI the judges can see; reading needs zero new crates (`reqwest`). IMAP is specified for organisation mode |
| 11 | Per-step approval of side effects; no separate "approve the plan" gate | Plan gate first | One approval per real consequence is what the user must see; a plan gate adds a click that carries no information for read-only steps |
| 12 | Sub-agents are personas on the same model and queue | One model per agent | 8 GB holds one 7B model; the repo already treats bots as personas |
| 13 | Eval runner is an ignored integration test driven by scripts | New `sovereign ring eval` subcommand or a new crate | Mirrors `demo_battery.rs`; no new binary surface |
| 14 | Hotkey default `Ctrl+Shift+Space` | `Ctrl+Space` | `Ctrl+Space` toggles the input method on Windows and is autocomplete in most editors; the old Ring chose `Ctrl+Shift+Space` for the same reason (`C:\maos\desktop\ring-overlay-host.cjs:20-27`) |

---

## A9 Prior architecture notes: agree or overrule

### v1 (`maos-ring-architecture.md`)

| v1 point | Verdict | Reason |
|---|---|---|
| Edge/hub split with a 31B hub model | **Overrule** | Needs 24–48 GB VRAM; the hardware is 8 GB |
| 270M intent model on every client | **Overrule** | No model on clients; routing is rules on the server |
| "Confidence < 0.7 → hub" | **Overrule** | No calibrated confidence exists; rules decide |
| Telemetry cache on each device | **Overrule** | Data stays on the daemon |
| Access policy in client code | **Overrule** | Policy is enforced in `ring/policy.rs` in the daemon |
| Node orchestrator, ChromaDB, PostgreSQL | **Overrule** | The Rust daemon already has all three roles |
| Ollama preferred | **Overrule** | It checks for updates on start; bundled `llama-server` only |
| Voice button | **Overrule** (non-goal) | No speech model is budgeted |
| Position-based access control idea | **Agree in principle, defer** | Becomes per-role tool filters with `ring_users.role` in organisation mode |
| Ring as a TUI component | **Agree** | A Ring tab in the existing TUI |

### v2 (`maos-ring-architecture-v2.md`)

| v2 point | Verdict | Note |
|---|---|---|
| One brain on the server, thin clients | **Agree** | A5 |
| Harness matters more than the model | **Agree** | The whole of A2 |
| Constrained decoding on every tool call | **Agree, and go further** | Ring drops native tool calling entirely (decision 3) |
| Small tool subsets | **Agree, and go further** | One tool per fill call |
| Recipes for top tasks | **Agree** | 17 recipes |
| Numbers from tools | **Agree** | Fact placeholders + numeral check (C8.5) |
| Verifier pass with a second model call | **Partly overrule** | The blocking check is code (C8.5). The model check (C8.7) is advisory and first on the cut list: a 7B model checking a 7B model is weak evidence |
| Memory | **Agree** | `ring_memory`, top 5 retrieved |
| Prompt caching, speculative decoding "measure first" | **Agree** | A7 |
| "Ring = a client of `POST /api/chat`, zero new backend" | **Overrule** | That gives a chat box in a small window, not an agent: no plan, no dry run, no undo, no background runs, no mail. Ring needs `/api/ring/*`. The chat API stays as it is |
| `--parallel 2–4` | **Overrule for now** | Halves the context per slot (A7) |
| Server-side policy and identity | **Agree** | Workstation identity now, `ring_users` later |
| Reranker, LoRA from audit traces | **Agree, post-SIH** | Not in scope |
| "Before SIH: R1–R4 only" | **Overrule** | The owner now wants the full Ring feature; it is gated by `ring.enabled` so the frozen demo is safe |

### Stage-1 review (B1–B5): keep them fixed

| Finding | How Ring keeps it fixed |
|---|---|
| B1 tools could reach `data_dir` | Every VPath resolves through the same deny roots (`data_dir`, audit key dir). `ring.sqlite`, quarantine and drafts live under `data_dir`, so no Ring tool can read or write them. Startup refuses a root that overlaps a protected directory |
| B2 sandbox had workspace-wide write | Ring's catalogue has no `run_sandbox` and no `write_file` |
| B3 ingest read any path | Ring reads only through VPaths; no absolute path is accepted anywhere in `/api/ring/*` |
| B4 no context budget | Every Ring call has a fixed `max_tokens`, clipped inputs (4000 chars per document, 120 handles per call, 2048-byte tool outputs) |
| B5 status re-verified the audit chain per poll | Ring adds no work to `/api/status`; the event stream replaces polling |

---

## A10 Capability map

Every capability the product goal names, and the thing that provides it.

| Capability | Provided by |
|---|---|
| Write an email | recipe `email_compose` → `email_draft`, `email_send` |
| Reply to an email | recipe `email_reply` |
| Summarize a thread | recipe `email_summarize` → `email_search`, `email_read`, prose call |
| Send through the organisation's server | `ring_mail.rs` SMTP transport + `MailPolicy` |
| Delegate to specialist bots | `ask_agent`; recipe steps with `agent = "…"` |
| Combine sub-agent answers | AgentReport JSON merged into run state; planner route |
| Find files | `search_files`, recipe `file_find` |
| Sort and organize | recipes `file_organize`, `file_sort` → `move_files` |
| Rename | recipe `file_rename` → `rename_files` |
| Deduplicate | recipe `file_dedupe` → `find_duplicates`, `trash_files` |
| Trash by rule ("older than a year") | recipe `file_trash` → `search_files`, `trash_files` |
| Refuse honestly | planner entry `cannot_do` → `done.remaining` (CONTRACTS C8.1) |
| Archive | recipe `file_archive` → `archive_files` |
| Extract fields from PDFs, scans, docx, xlsx, CSV | `extract_fields` over `sovereign-ingest/src/extract.rs` |
| Extract tables | `extract_table` |
| Output to xlsx | `table_to_xlsx`, `make_xlsx` |
| Output to docx / fill a report | `make_docx` with args filled under schema |
| Output a summary | prose call with fact placeholders |
| "What changed since last week" | recipe `what_changed` → `search_files` with `modified_after`. Deleted files are **not** detected (RISKS.md non-goals) |
| "Draft the weekly report and email it" | recipe `weekly_report` |
| Plan shown and editable | `plan` event, `POST …/plan` |
| Background, resumable, cancellable | A6 |
| OS notification when done | `notify` event → Tauri notification plugin / terminal bell |
| Undo | `ring_journal`, `undo_last`, `POST /api/ring/undo/{id}` |
| Honest failure | `done.status = partial` + `remaining`; no step result is ever synthesised |
