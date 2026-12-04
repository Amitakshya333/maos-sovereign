# D8 — MAOS Ring Work Packages

23 packages, `RING-00` to `RING-22`. Each one is written so that a worker who reads **only its own section plus the document anchors it names** can build it without asking anything.

Order: thin slice (one recipe, dry-run, approve, undo, in CLI **and** overlay) → email → agent to agent → extraction → hardening and eval.

---

## W0 Rules for every package

### W0.1 Who owns what

Three workers. A worker runs **one package at a time**, in the order of W0.3. Workers of different owners run in parallel.

| Owner | Worktree | May touch (only inside the package's own file lists) |
|---|---|---|
| `core` | `C:\maos-sovereign-wt\core` | `crates/sovereign-agent/**`, `crates/sovereign/**` except `tests/ring_eval.rs`, `crates/sovereign-llm/**`, `crates/sovereign-safety/**`, `bots/**`, `recipes/**`, `sovereign.example.toml`, root `Cargo.lock` |
| `ingest` | `C:\maos-sovereign-wt\ingest` | `web-gui/**`, `desktop/src-tauri/**`, `crates/sovereign-ingest/**`, `scripts/package-*.ps1`, `docs/ASSETS.md`, `docs/INSTALL.md`, `.github/workflows/ci.yml`, `eval/ring/fixtures/scans/**` |
| `lead` | `C:\maos-sovereign-wt\lead` (created in RING-00) | `eval/ring/**` except `fixtures/scans/**`, `crates/sovereign/tests/ring_eval.rs`, `scripts/ring-eval.ps1`, `scripts/ring-eval.sh`, `scripts/e2e.ps1`, `docs/API.md`, `docs/status/ring.md`, merges and tags |

Each worker also appends to its own `docs/status/<owner>.md`.

**Why no two parallel packages share a file.** Every file belongs to exactly one owner, and an owner never runs two packages at once. There are three deliberate exceptions, each ordered by a dependency so they are never parallel:

| File | Touched by | Why it is safe |
|---|---|---|
| `crates/sovereign/Cargo.toml`, `crates/sovereign-ingest/Cargo.toml`, root `Cargo.lock` | RING-01 only | **All** new Rust dependencies of the whole feature are added in RING-01, so the lock file changes once. Later packages add no dependency |
| the constant `MAILPIT_ARGS` in `crates/sovereign/src/ring_mail.rs` | RING-08 (`core`) writes it, RING-09 (`ingest`) may correct it | RING-09 depends on RING-08; no later `core` package edits `ring_mail.rs` before RING-09 is merged |
| `eval/ring/fixtures/scans/**` | RING-15 (`ingest`) | Lead packages only read it |

`desktop/src-tauri` is its own cargo workspace with its own `Cargo.lock`; only RING-06 and RING-21 change it.

### W0.2 Branches, merges, tags

- Branch per package, named in the package table, cut from `main` at the time the package starts.
- Workers never merge. The **lead** merges in `C:\maos-sovereign` with `git merge --no-ff <branch>`, runs the acceptance block of that package again on `main`, then updates `docs/status/ring.md`.
- If the merged `main` fails a gate that the branch passed, the lead reverts the merge commit (`git revert -m 1 <merge>`) and returns the package to its owner with the failing output. No fixing on `main`.
- Tags by the lead: `ring-base` (RING-00), `ring-slice` (RING-07), `ring-mail` (RING-10), `ring-agents` (RING-14), `ring-extract` (RING-17), `ring-rc1` (RING-22).
- Push `main` and tags to the private `origin` only after the gates pass locally. No force-push, ever.
- A worker starting a package first runs `git -C <worktree> switch -c <branch> main`. If its dependency is not on `main` yet, it waits; it does not branch from another feature branch.

### W0.3 Build order

| Wave | `core` | `ingest` | `lead` |
|---|---|---|---|
| 0 | — | — | RING-00 baseline |
| 1 slice | RING-01 → RING-02 → RING-03 → RING-04 | RING-05 → RING-06 | RING-07 (after RING-03; closes after RING-04 and RING-06) |
| 2 email | RING-08 | RING-15 (while `core` builds RING-08) → RING-09 | RING-10 |
| 3 agents | RING-11 → RING-12 | RING-13 | RING-14 |
| 4 extraction | RING-16 | — | RING-17 |
| 5 hardening | RING-18 → RING-19 → RING-20 | RING-21 | RING-22 |

```mermaid
graph LR
  R00[00 baseline] --> R01[01 fs core] --> R02[02 harness] --> R03[03 daemon api] --> R04[04 cli]
  R00 --> R05[05 overlay] --> R06[06 shell]
  R03 --> R06
  R03 --> R07[07 eval slice]
  R04 --> R07
  R06 --> R07
  R07 --> R08[08 mail] --> R09[09 mail pack + gui] --> R10[10 eval mail]
  R01 --> R15[15 doc extract]
  R08 --> R11[11 delegation] --> R12[12 planner] --> R14[14 eval agents]
  R09 --> R13[13 workspace gui]
  R12 --> R13
  R15 --> R16[16 extraction]
  R12 --> R16 --> R17[17 eval extract]
  R17 --> R18[18 resume memory speed] --> R19[19 tui] --> R20[20 red team]
  R13 --> R21[21 ci platforms]
  R20 --> R22[22 release]
  R21 --> R22
```

If time runs out, stop at the latest tag that passed its gate. Each tag is a demo that works. The cut list is in RISKS.md.

### W0.4 The gate

Every package ends with the same block (its section prints the exact lines):

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `npm --prefix web-gui run build`
5. for packages that touch the shell: the same three cargo commands with `--manifest-path desktop\src-tauri\Cargo.toml`
6. package-specific commands
7. from RING-07 on: `.\scripts\ring-eval.ps1 -Scripted`, and the live subset of EVAL.md E9
8. `.\scripts\e2e.ps1`
9. `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery` — the existing demo must still give battery ≥ 19/20 and rehearsal 3/3

Lines 7 (live), 8 and 9 load models; the scripts take `C:\maos-sovereign-wt\gpu.lock` themselves. Run the lines one at a time (Windows PowerShell 5.1 has no `&&`).

A package that cannot pass line 9 is **not** done, even if all Ring tests pass: the existing demo outranks the new feature.

### W0.5 Conventions all Ring code follows

| Topic | Rule |
|---|---|
| Errors | Ring functions return `Result<T, RingError>`; `RingError { code: &'static str, message: String }`; `code` is always one of CONTRACTS C12. Convert to `SovereignError` only at the tool boundary |
| Time | UTC, RFC 3339 strings in JSON and SQLite |
| IDs | CONTRACTS C2. Generated with `uuid` v4, prefixed (`run_`, `jrn_`, `apr_` …) |
| Blocking work | File I/O, hashing and SQLite run inside `tokio::task::spawn_blocking` |
| Audit | Every side effect records its C10 event **before** it happens (intent) and after (result). If the audit sink returns an error, the side effect does not happen and the run ends with `error audit_unavailable` |
| Logging | `tracing`, never `println!` in library code. Never log file content, email bodies or the token |
| Tests | No GPU, no network beyond loopback, temp directories only (`std::env::temp_dir()` + uuid; removed at the end). Model output comes from a `ScriptedLlm` (defined once in RING-02, reused by later test files through `#[path]` include of `tests/common/scripted_llm.rs`) |
| Numbers in docs and status files | measured, with the command that produced them, or the word **estimate** |

---

## RING-00 — Baseline: land pending changes, tag, worktrees

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-00 | `lead` | `ring/00-baseline` | nothing | S | 0 |

**Goal.** Give every later package a clean, tagged `main` that contains the Ring documents, and a worktree for the lead.

**Read first.**

- `docs/ring/ARCHITECTURE.md` A1 (ground truth)
- `docs/ring/RISKS.md` appendix, item Q1 (the owner's decision on the uncommitted files; if the owner gave none, use the default written there)

**Files to create.**

- `docs/status/ring.md`

**Files to modify.**

- none by hand. This package **commits** files that are already modified in `C:\maos-sovereign`: the 20 files listed in step 1 and `docs/ring/**`

**Must not touch.** Everything not listed above. In particular:

- the content of any of the 20 modified files (commit them as they are, or stash them; do not edit them)
- `docs/ring/**` content

**Spec.**

This is the only package that runs in `C:\maos-sovereign` itself (ignore the "Worktree" line of the prompt for steps 1–7).

1. `git -C "C:\maos-sovereign" status --short` must show exactly these modified files and the untracked `docs/ring/`:
   `crates/sovereign-agent/src/artifacts.rs`, `crates/sovereign-agent/src/tools.rs`, `crates/sovereign-agent/tests/agent_tests.rs`, `crates/sovereign-ingest/src/pipeline.rs`, `crates/sovereign-ingest/tests/ingest_tests.rs`, `crates/sovereign-safety/src/calculation.rs`, `crates/sovereign-safety/src/lib.rs`, `crates/sovereign-safety/src/parser.rs`, `crates/sovereign-sandbox/src/bin/sandbox_probe.rs`, `crates/sovereign-sandbox/src/linux.rs`, `crates/sovereign-sandbox/src/windows.rs`, `crates/sovereign-sandbox/tests/sandbox_integration.rs`, `crates/sovereign/src/server.rs`, `crates/sovereign/tests/daemon_tests.rs`, `docs/INSTALL.md`, `scripts/demo-rehearsal.ps1`, `scripts/e2e.ps1`, `scripts/offline-install-e2e.ps1`, `scripts/package-model-pack.ps1`, `sovereign.example.toml`.
   If the list differs, write the difference into `docs/status/ring.md` and continue with the files that are actually modified.
2. `git switch -c ring/00-baseline` (the modified files travel with you).
3. Run acceptance lines 1–4, then `.\scripts\e2e.ps1`, then `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`, on the dirty tree.
4. **If all pass:** two commits.
   - `git add` the 20 files → `chore: land hardening (token file mode, ingest audit intents, sandbox scratch guard, CSV byte cap, portable example paths)`
   - `git add docs/ring` → `docs(ring): Ring architecture, contracts and work packages`
5. **If any fail:** do not commit the 20 files. `git stash push -m pre-ring-hardening -- <the 20 paths>`; re-run step 3 on the clean tree (it must pass; if it does not, stop and report — `main` is broken independently of Ring). Commit only `docs/ring`. Write the failing output into `docs/status/ring.md` under "Owner action needed".
6. Create `docs/status/ring.md`: a table with one row per package RING-00…RING-22 (columns: package, owner, branch, status `todo|doing|review|merged`, merge commit, date, eval summary). Commit it.
7. `git switch main`, `git merge --no-ff ring/00-baseline`, re-run step 3, `git tag ring-base`.
8. `git worktree add "C:\maos-sovereign-wt\lead" -b ring/lead-idle main`.
9. In the two existing worktrees nothing is changed by you. Their workers switch branches themselves (their prompts say how). The old branches `dev/core` and `dev/gui` stay as they are.
10. `git push origin main ring-base`.

**Tests to add.**

None. This package adds no code.

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- `git tag --list ring-base` prints `ring-base`
- `git worktree list` shows `C:/maos-sovereign-wt/lead`
- `docs/status/ring.md` exists with 23 rows

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-00 (Baseline: land pending changes, tag, worktrees). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/00-baseline main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-00". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/ARCHITECTURE.md` A1 (ground truth); `docs/ring/RISKS.md` appendix, item Q1 (the owner's decision on the uncommitted files; if the owner gave none, use the default written there).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Give every later package a clean, tagged `main` that contains the Ring documents, and a worktree for the lead.

FILES YOU MAY CREATE
- `docs/status/ring.md`

FILES YOU MAY MODIFY
- none by hand. This package **commits** files that are already modified in `C:\maos-sovereign`: the 20 files listed in step 1 and `docs/ring/**`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- the content of any of the 20 modified files (commit them as they are, or stash them; do not edit them)
- `docs/ring/**` content
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-00" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-01 — File core: roots, store, file host, journaled ops

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-01 | `core` | `ring/01-fs-core` | RING-00 | L | 1 |

**Goal.** A library, with no model and no HTTP, that can list and search files under named roots, build a batch of file operations as a dry run, apply it with a crash-safe journal, and undo it. Also: add every new Rust dependency of the whole Ring feature, once.

**Read first.**

- `docs/ring/CONTRACTS.md` C1 (`[ring]`, `[ring.roots]`), C2, C6.1, C6.2, C6.3 tools 1, 2, 5, 6, 7, 8, 9, 21, C9 (migration 1 and crash rules), C12
- `docs/ring/ARCHITECTURE.md` A3, A5 (the `FileHost` trait), A6
- `docs/ring/PLATFORMS.md` P3, P4, P9
- `docs/ring/SECURITY.md` S5
- `crates/sovereign-agent/src/paths.rs` (reuse, do not change)

**Files to create.**

- `crates/sovereign-agent/src/ring/mod.rs`
- `crates/sovereign-agent/src/ring/types.rs`
- `crates/sovereign-agent/src/ring/roots.rs`
- `crates/sovereign-agent/src/ring/store.rs`
- `crates/sovereign-agent/src/ring/filehost.rs`
- `crates/sovereign-agent/src/ring/fsops.rs`
- `crates/sovereign-agent/src/ring/policy.rs`
- `crates/sovereign-agent/src/ring/tools.rs`
- `crates/sovereign-agent/tests/ring_fs_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/lib.rs` (one line: `pub mod ring;`)
- `crates/sovereign-agent/Cargo.toml`
- `crates/sovereign/Cargo.toml` (dependency line only)
- `crates/sovereign-ingest/Cargo.toml` (dependency lines only)
- `Cargo.lock`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`

**Spec.**

1. **Dependencies (the only package that adds any).** This step needs the internet once, on the dev box; nothing at run time does.
   - `crates/sovereign-agent/Cargo.toml` `[dependencies]`: `rusqlite = { version = "0.32", features = ["bundled"] }` (identical to `sovereign-kb`), `regex.workspace = true`, `toml.workspace = true`, `chrono.workspace = true`, `zip = "2.2"` (move it up from `[dev-dependencies]`), and `dirs` added with `cargo add dirs -p sovereign-agent` (keep the version cargo writes).
   - `crates/sovereign/Cargo.toml`: `cargo add lettre -p sovereign --no-default-features --features builder,smtp-transport,tokio1-native-tls`.
   - `crates/sovereign-ingest/Cargo.toml`: `cargo add calamine -p sovereign-ingest`, `zip = "2.2"`, `quick-xml = "0.37"` (same versions as `sovereign-office`).
   - Run `cargo build --workspace`. Record in your report: each new crate version, and the output of `cargo tree -p sovereign -i native-tls` (it must show `reqwest` already used `native-tls`; if `lettre` pulled in a second TLS stack, say so).
   - These crates are unused until later packages. That is intended.
2. **`types.rs`**: serde types for C2 (`VPath`, `FileRef`, `FileRecord`, id newtypes), `Effect`, `Tier`, `Taint`, `RunStatus`, `StepStatus`, `FileOp`, `AppliedOp`, `OpOutcome`, the `file_ops` and `undo` preview objects of C4, `RingError` (W0.5). Field names exactly as CONTRACTS; `#[serde(rename_all = "snake_case")]` on enums.
3. **`roots.rs`**: `RingRoots::from_config(map, workspace_root, deny_roots)`. `"auto"` resolves through `dirs::desktop_dir()`, `download_dir()`, `document_dir()` (P3). Missing folder → root dropped and reported in `missing()`. Overlap with a deny root (`paths::paths_overlap`) → error with the C1 text. `parse(&str) -> VPath` rejects: unknown root, empty, `..` components, a leading `/` or drive letter after the root, `\`, NUL. `resolve_read(&VPath)` and `resolve_write(&VPath)` call `paths::resolve_confined_read_with_deny` / `resolve_confined_write_with_deny` with that root. `to_vpath(abs)` for display. Absolute paths never appear in a `Serialize` type.
4. **`store.rs`**: `RingStore::open(path)`; `PRAGMA journal_mode=WAL; foreign_keys=ON`; migration 1 of C9 **complete** (all seven tables now, including mail, memory, contacts), guarded by `user_version`. Methods needed by this package: journals and ops (insert pending, mark op `done`/`failed`/`undone`/`undo_failed`, load, list undoable for a user, expire). Run/event methods are added by RING-02.
5. **`filehost.rs`**: the trait exactly as ARCHITECTURE A5, plus `LocalFileHost { roots, quarantine_dir }`.
   - `list`/`search`: skip symlinks (`symlink_metadata().is_symlink()`), skip entries whose name starts with `~$` or equals `desktop.ini`/`Thumbs.db`; `search` honours every filter and the `sort` enum of C6.3 tool 2; hard cap 500 results, `truncated` flag.
   - `hash`: SHA-256, streaming, 1 MiB buffer.
   - `apply(op)`: `mkdir` (create_dir_all, records which levels it created), `move`/`rename` (the move primitive of A6: `fs::rename`; on `ErrorKind::CrossesDevices` **or** raw OS error 17 (Windows `ERROR_NOT_SAME_DEVICE`) / 18 (Unix `EXDEV`): copy → `sync_all` → hash compare → remove source), `copy`, `trash` (move into `<quarantine_dir>/<journal_id>/<idx>__<name>`). Destination exists → never overwrite: return `OpOutcome::Conflict`.
   - `undo(op)`: the table of A6, with its preconditions.
6. **`fsops.rs`** (host-independent, takes `&dyn FileHost` and `&RingStore`):
   - `plan_batch(kind, requests) -> Batch`: builds ops, computes `mkdir` ops for missing destination folders, resolves name conflicts by the rule of P9 (`name (2).ext`, up to 99, then `skip` with reason), records each source's `size` and `mtime`. Performs **no write**. Produces the `file_ops` preview (C4).
   - `apply_batch(batch, exclude_ops, journal_id)`: inserts the journal and all ops as `pending` in one transaction, then per op: re-stat the source (size or mtime changed → `conflict_changed`), hash it, `host.apply`, mark the row. Returns the tool result of C6.3 (`applied`, `skipped`, `failed`, `dirs_created`, `moved`).
   - `undo_journal(journal_id, user)`: reverse order, per-op preconditions, result journal status `undone` or `undo_partial`.
   - `reconcile_after_crash()`: the per-op table of A6. `purge_expired(retention_days)`.
   - Name rules (P9): reject names with `<>:"/\|?*`, control characters, trailing dot or space, reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`9`, `LPT1`–`9`, any case, with or without extension), length > 200 bytes. `rename_files` may not change the extension.
7. **`policy.rs`**: `tier_for(effect, tool, taint, planned_before_taint) -> Tier` (the tables of C6.1 and C6.3), `check_pins(pins, batch) -> Result<(), RingError{code:"pin_violation"}>` (every destination VPath must be under `pins.dest_root`, every source under `pins.source_root`, when the pin is set).
8. **`tools.rs`**: `RingToolSpec { name, effect, schema: fn(&SchemaCtx) -> serde_json::Value }` and a static catalogue with the 8 tools of this package (1, 2, 5, 6, 7, 8, 9, 21). `SchemaCtx` carries the run's current file handles so that `FileRef` parameters become a JSON-Schema `enum` (C8.3). Two entry points: `preview(name, args, ctx) -> PreviewOutcome` (for `read` tools this already is the result) and `apply(name, prepared, exclude_ops, ctx) -> Value`. Handles: `ctx.handles` maps `f<N>` → `FileRecord` and is updated after a move so the handle follows the file.
9. `mod.rs` re-exports the public items. Everything is `pub` only as far as `sovereign` needs.

**Tests to add.**

File `crates/sovereign-agent/tests/ring_fs_tests.rs`. Temp directories as roots.

| Test | Asserts |
|---|---|
| `vpath_rejects_dotdot_absolute_backslash_and_unknown_root` | each of `downloads:/../x`, `downloads:/C:/x`, `downloads:\x`, `nope:/x` → `invalid_input` or `root_unavailable` |
| `roots_drop_missing_folder_and_refuse_overlap_with_deny_root` | missing folder listed in `missing()`; a root equal to a deny root → error text of C1 |
| `store_migration_creates_all_tables_and_is_idempotent` | opening twice leaves `user_version = 1` and 7 tables |
| `search_files_filters_and_sorts` | `ext`, `name_contains`, `modified_after` filters; `sort = modified_desc` order; `truncated` at the cap |
| `list_and_search_skip_symlinks_and_office_lock_files` | a symlink (test skipped on Windows when symlink creation is not permitted) and `~$x.docx` are absent |
| `plan_batch_writes_nothing` | tree hash identical before and after `plan_batch` |
| `move_batch_apply_then_undo_restores_tree_hash` | after apply: files at destinations, journal `applied`; after undo: tree hash equals the original, created folders removed |
| `move_conflict_renames_and_never_overwrites` | existing `a.pdf` at destination keeps its bytes; moved file is `a (2).pdf` |
| `trash_moves_to_quarantine_and_undo_restores_bytes` | quarantine file has the journaled SHA-256; original path absent; undo restores identical bytes |
| `apply_marks_conflict_changed_when_source_modified_after_preview` | that op `failed` with `conflict_changed`; the other ops applied |
| `undo_reports_undo_conflict_when_destination_modified` | journal `undo_partial`; the modified file untouched |
| `cross_device_fallback_copies_verifies_then_removes_source` | with a host test hook forcing the rename error: destination hash equals source hash; source gone |
| `reconcile_after_crash_follows_the_table` | four ops prepared in the four on-disk states of A6 end in the listed statuses |
| `rename_rejects_extension_change_and_reserved_names` | `a.pdf`→`a.exe` and →`CON.pdf` → `invalid_input` |
| `pin_check_rejects_destination_outside_dest_root` | `pin_violation` |
| `exclude_ops_are_skipped_and_counted` | excluded indices are not applied and appear in `skipped` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-01 (File core: roots, store, file host, journaled ops). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/01-fs-core main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-01". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CONTRACTS.md` C1 (`[ring]`, `[ring.roots]`), C2, C6.1, C6.2, C6.3 tools 1, 2, 5, 6, 7, 8, 9, 21, C9 (migration 1 and crash rules), C12; `docs/ring/ARCHITECTURE.md` A3, A5 (the `FileHost` trait), A6; `docs/ring/PLATFORMS.md` P3, P4, P9; `docs/ring/SECURITY.md` S5; `crates/sovereign-agent/src/paths.rs` (reuse, do not change).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
A library, with no model and no HTTP, that can list and search files under named roots, build a batch of file operations as a dry run, apply it with a crash-safe journal, and undo it. Also: add every new Rust dependency of the whole Ring feature, once.

FILES YOU MAY CREATE
- `crates/sovereign-agent/src/ring/mod.rs`
- `crates/sovereign-agent/src/ring/types.rs`
- `crates/sovereign-agent/src/ring/roots.rs`
- `crates/sovereign-agent/src/ring/store.rs`
- `crates/sovereign-agent/src/ring/filehost.rs`
- `crates/sovereign-agent/src/ring/fsops.rs`
- `crates/sovereign-agent/src/ring/policy.rs`
- `crates/sovereign-agent/src/ring/tools.rs`
- `crates/sovereign-agent/tests/ring_fs_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/lib.rs` (one line: `pub mod ring;`)
- `crates/sovereign-agent/Cargo.toml`
- `crates/sovereign/Cargo.toml` (dependency line only)
- `crates/sovereign-ingest/Cargo.toml` (dependency lines only)
- `Cargo.lock`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-01" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-02 — Harness: recipes, router, constrained calls, executor

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-02 | `core` | `ring/02-harness` | RING-01 | L | 1 |

**Goal.** Turn a prompt into a finished run for single-recipe file tasks: route, fill slots, run steps, ask for approval with an exact preview, apply, checkpoint, emit the event log, support dry-run, cancel, resume and undo. Still no HTTP.

**Read first.**

- `docs/ring/CONTRACTS.md` C4, C5, C7 (all), C8 intro, C8.2, C8.3, C8.5, C9 (runs, events, crash rules), C10, C12
- `docs/ring/ARCHITECTURE.md` A2, A4, A6
- `docs/ring/SECURITY.md` S3, S7
- `crates/sovereign-agent/src/loop_runner.rs` (read only: `AgentLlm`, `AgentAuditSink`, how it fails closed on audit errors)
- `crates/sovereign-agent/src/approval.rs` (read only: `ApprovalHub`)

**Files to create.**

- `crates/sovereign-agent/src/ring/recipe.rs`
- `crates/sovereign-agent/src/ring/router.rs`
- `crates/sovereign-agent/src/ring/llmcalls.rs`
- `crates/sovereign-agent/src/ring/executor.rs`
- `recipes/file_organize.toml`
- `recipes/file_sort.toml`
- `recipes/file_find.toml`
- `recipes/file_rename.toml`
- `recipes/file_trash.toml`
- `recipes/undo.toml`
- `recipes/what_changed.toml`
- `crates/sovereign-agent/tests/ring_harness_tests.rs`
- `crates/sovereign-agent/tests/common/scripted_llm.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/mod.rs`
- `crates/sovereign-agent/src/ring/types.rs` (add `Plan`, `PlanStep`, `RingEvent`, `RunState`)
- `crates/sovereign-agent/src/ring/store.rs` (run, event, checkpoint methods)
- `crates/sovereign-agent/src/ring/tools.rs` (only if a bug from RING-01 blocks you)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/**`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`, `bots/**`

**Spec.**

1. **`recipe.rs`**: load every `*.toml` in `recipes_dir` into `Recipe` (C7 field reference). Validation at load, each failure names the file and the field: unknown tool; `fill` argument not in the tool schema; template ref to an unknown slot or to a later step; `effect` of the recipe step differing from the catalogue; duplicate id. A recipe that names a tool **not yet in the catalogue** is skipped with a `tracing::warn!` and listed with `valid=false`; the others load. Template engine: only the forms of C7 "Templates"; unresolved → `template_unresolved`.
2. **Recipes**: write the seven files with the tool sequences of C7 "Recipes shipped". `file_organize` is the worked example in C7; copy it. `file_sort` uses the recipe-only form of `move_files` (`files` + `auto_group`), folder names from C7 rule 6. `what_changed` has a slot `since` (enum `today`, `yesterday`, `this_week`, `last_week`, `this_month`; code turns it into `modified_after`; "since last week" = 7 days) and searches every available root among `downloads`, `documents`, `desktop`.
3. **`router.rs`**: `route(prompt, recipes) -> Route`. Deterministic, in this order: (a) the existing safety refusal check; (b) collect recipes whose `match` regex hits; (c) exactly one hit and the prompt has no conjunction that joins two actions (`\b(and then|then|and also|, and)\b` followed within 6 words by a verb from the union of all recipes' `verbs`) → `Recipe(id)`; (d) two or more hits, or the conjunction case → `Planner(candidate ids)`; (e) no hit → `Chat`. Until RING-12 lands, `Planner` ends the run with `done.status = "partial"` and the one `remaining` line `This needs more than one kind of step; multi-step planning arrives in a later build.` RING-12 deletes that branch. `Chat` = one `prose` call with the prompt and the top memory rows, no tools.
4. **`llmcalls.rs`**: one function per call kind, each building `messages` (constant system text first, so the prefix can be cached) and a `json_schema`, calling `AgentLlm::stream_completion` with `tools: vec![]`, `temperature: Some(0.0)`, the token caps of C8, and validating the reply against the same schema in code. Invalid → one retry with the validation error appended as a user message → `model_output_invalid`. This package implements `slots` (C8.2, both phases), `args` (C8.3) and `prose` (C8.5, placeholders left as text; RING-08 adds the verifier). Count every call in `RunState.model_calls`.
5. **`executor.rs`**: `RingRuntime { store, host, roots, recipes, llm, approvals: Arc<ApprovalHub>, audit, config }` with:
   - `start_run(StartRun{prompt, mode, auto_approve, user, client}) -> run_id` → `run_active` (409) if that user has a run in `running`/`waiting_approval`. Spawns the run task.
   - `subscribe(run_id, after_seq) -> Stream<RingEvent>`: replays from SQLite, then tails a `tokio::sync::broadcast`. Every event is written to `ring_events` **before** it is broadcast.
   - `cancel(run_id)`, `resume(run_id)`, `undo(journal_id, user)`, `list_undo(user)`, `get_run`, `list_runs`.
   - `startup()`: C9 crash rules + `fsops::reconcile_after_crash` + `purge_expired`.
   - The run task: `run_started` → route → `plan` (for a recipe: its steps, with pins from phase-1 slots, filled **before any tool runs**) → for each step: `step_started`; fill args if the step has `fill`; `preview`; `policy::check_pins`; tier from `policy::tier_for`; if tier needs a person and `auto_approve` does not cover it → register with `ApprovalHub` an `ApprovalRequest { tool, risk: <tier>, args: {"ring": true, "run_id", "step_id", "tier", "effect", "taint", "preview"} }`, emit `approval_required`, set status `waiting_approval`, wait (`approval_timeout_secs`); on allow → `apply`; on deny/timeout → step `denied`, run continues with steps that do not depend on it and ends `partial`. Then `step_result`, taint update, `undo_available` after a journal, checkpoint (A6), `checkpoint` event. At the end: `prose` call for answer-only recipes, `finish` templates otherwise, `done` with `remaining` and `model_calls`.
   - `mode = "dry_run"`: `local_write` and `send` steps stop after `preview`; `step_result.status = "skipped_dry_run"` with the preview attached; no approval is requested; `done.status = "partial"`.
   - Approval `edits` and `exclude_ops` reach the executor through `RingRuntime::set_decision_extras(approval_id, extras)` (a `Mutex<HashMap>` read right after `wait_for_decision` returns), because `ApprovalHub::resolve` carries only a bool and must not change.
   - Audit: every row of C10 that applies to this package, intent before effect. Audit error → no side effect, `error` event `audit_unavailable`, run `failed`.
   - Cancel: checked between steps and while waiting for approval. A batch that has started applying finishes its current op, then stops; the journal keeps what was done (undoable).
   - Resume: only from `interrupted`; reloads `state_json`; continues at the first step not `done`; a step that was `waiting_approval` asks again; emits `ring_run_resumed`.
6. **`tests/common/scripted_llm.rs`**: `ScriptedLlm::new(Vec<String>)` implementing `AgentLlm`; returns the next string per call, records every request (`messages`, `json_schema`) for assertions, errors with `scripted outputs exhausted at call N` when empty.

**Tests to add.**

File `crates/sovereign-agent/tests/ring_harness_tests.rs`. Uses `ScriptedLlm`, temp roots, an in-memory audit sink.

| Test | Asserts |
|---|---|
| `all_shipped_recipes_load_and_validate` | the 7 files load with `valid = true` |
| `recipe_loader_rejects_unknown_tool_and_bad_template_ref` | two broken TOML strings → errors naming the field |
| `router_one_match_is_recipe_two_matches_or_conjunction_is_planner_none_is_chat` | four prompts → the four routes |
| `pinned_slots_are_filled_before_any_tool_runs` | the first recorded model request contains the prompt and no file name from the fixture |
| `args_schema_enum_lists_only_handles_of_this_run` | the recorded `json_schema` for `move_files` has an `enum` equal to the handles from `search_files` |
| `file_organize_emits_events_in_contract_order` | event names equal `run_started, route, plan, checkpoint, step_started, tool_call, step_result, checkpoint, …, approval_required, approval_resolved, step_result, undo_available, checkpoint, done`; `seq` strictly increasing from 1 |
| `allow_applies_batch_and_done_is_completed` | files moved; `done.status = completed`; journal `applied` |
| `dry_run_skips_local_write_and_changes_nothing` | `step_result.status = skipped_dry_run` with a `file_ops` preview; tree hash unchanged; no approval event; `done.status = partial` |
| `deny_gives_partial_with_remaining_and_no_change` | tree unchanged; `remaining` non-empty |
| `approval_timeout_is_a_denial` | with `approval_timeout_secs = 1`: step `denied`, error code `approval_timeout` |
| `auto_approve_safe_never_covers_confirm_tier` | with `auto_approve = "safe"` a `move_files` step still emits `approval_required` |
| `pin_violation_is_denied_without_asking` | scripted args put a file under another root → `pin_violation`; 0 `approval_required`; audit has `ring_policy_denied` |
| `missing_required_slot_gives_need_to_know_line` | slot `null` → steps `skipped`; `remaining[0]` starts with `I need to know:` |
| `invalid_model_output_retries_once_then_fails_step` | two bad outputs → `model_output_invalid`; exactly 2 calls recorded for that step |
| `cancel_stops_before_the_next_step` | status `cancelled`; later steps `pending` |
| `event_log_replays_from_seq` | `subscribe(run, 5)` after the run ended yields events 6…n, identical to the live ones |
| `interrupted_run_resumes_at_first_unfinished_step` | drop the runtime after step 2's checkpoint; new runtime `startup()` marks `interrupted`; `resume` runs steps 3…; step 1 and 2 tools are not called again |
| `audit_error_before_batch_moves_nothing` | sink fails on `ring_journal_applied` intent → tree unchanged; `error.code = audit_unavailable` |
| `file_sort_uses_fixed_folder_names` | `x.pdf` → `PDF/`, `y.csv` → `Spreadsheets/`, `z.bin` → `Other/` |
| `undo_recipe_reverses_newest_journal` | run organize, then prompt `undo that` → tree restored |
| `what_changed_lists_only_files_modified_inside_the_window` | scripted `since = last_week`; `search_files` called with `modified_after` = now − 7 d (± 1 min) |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-02 (Harness: recipes, router, constrained calls, executor). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/02-harness main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-02". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CONTRACTS.md` C4, C5, C7 (all), C8 intro, C8.2, C8.3, C8.5, C9 (runs, events, crash rules), C10, C12; `docs/ring/ARCHITECTURE.md` A2, A4, A6; `docs/ring/SECURITY.md` S3, S7; `crates/sovereign-agent/src/loop_runner.rs` (read only: `AgentLlm`, `AgentAuditSink`, how it fails closed on audit errors); `crates/sovereign-agent/src/approval.rs` (read only: `ApprovalHub`).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Turn a prompt into a finished run for single-recipe file tasks: route, fill slots, run steps, ask for approval with an exact preview, apply, checkpoint, emit the event log, support dry-run, cancel, resume and undo. Still no HTTP.

FILES YOU MAY CREATE
- `crates/sovereign-agent/src/ring/recipe.rs`
- `crates/sovereign-agent/src/ring/router.rs`
- `crates/sovereign-agent/src/ring/llmcalls.rs`
- `crates/sovereign-agent/src/ring/executor.rs`
- `recipes/file_organize.toml`
- `recipes/file_sort.toml`
- `recipes/file_find.toml`
- `recipes/file_rename.toml`
- `recipes/file_trash.toml`
- `recipes/undo.toml`
- `recipes/what_changed.toml`
- `crates/sovereign-agent/tests/ring_harness_tests.rs`
- `crates/sovereign-agent/tests/common/scripted_llm.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/mod.rs`
- `crates/sovereign-agent/src/ring/types.rs` (add `Plan`, `PlanStep`, `RingEvent`, `RunState`)
- `crates/sovereign-agent/src/ring/store.rs` (run, event, checkpoint methods)
- `crates/sovereign-agent/src/ring/tools.rs` (only if a bug from RING-01 blocks you)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/**`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`, `bots/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-02" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-03 — Daemon: config, services, HTTP routes, SSE

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-03 | `core` | `ring/03-daemon-api` | RING-02 | M | 1 |

**Goal.** Expose the harness through the daemon: parse `[ring]`, build the runtime when enabled, serve every route of CONTRACTS C3 that the slice needs, and leave the daemon unchanged in behaviour when Ring is off.

**Read first.**

- `docs/ring/CONTRACTS.md` C1 (all, including the validation table), C3 (all), C4 (framing), C12
- `docs/ring/SECURITY.md` S8, S9
- `docs/API.md`
- `crates/sovereign/src/server.rs` (`AppState`, `build_router`, `post_chat` SSE framing, `post_approval`, auth)
- `crates/sovereign/src/config.rs`, `services.rs`

**Files to create.**

- `crates/sovereign/src/ring_api.rs`
- `crates/sovereign/tests/ring_api_tests.rs`

**Files to modify.**

- `crates/sovereign/src/config.rs`
- `crates/sovereign/src/services.rs`
- `crates/sovereign/src/server.rs`
- `crates/sovereign/src/main.rs` (one line: `mod ring_api;`), or `lib.rs` if that is where the crate declares its modules
- `sovereign.example.toml`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- the body of `post_chat` and its SSE events
- `crates/sovereign/tests/ring_eval.rs`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`

**Spec.**

1. **`config.rs`**: parse **all** of C1 now (`[ring]`, `[ring.roots]`, `[ring.mail]`, `[ring.mail.demo_server]`) into `SovereignConfig.ring: RingConfig` with the defaults shown in C1, so that no later package edits this file. Apply the hard caps (`max_plan_steps ≤ 12`, `max_delegation_depth ≤ 2`, `send_delay_secs ≤ 60`) by clamping with a `warn!`. Implement every row of the startup validation table with the exact error text. `recipes_dir` resolves relative to the config file, like `bots_dir`. The two `[runtime]` keys belong to RING-18; do not add them.
2. **`services.rs`**: when `ring.enabled`, build `RingRuntime` (store at `<data_dir>/ring/ring.sqlite`, quarantine at `<data_dir>/ring/quarantine`, `LocalFileHost`, deny roots = the existing deny roots, the existing reasoning `AgentLlm`, the existing `ApprovalHub` and audit sink), call `startup()`, and put it in `AppServices.ring: Option<Arc<RingRuntime>>`. `user` for every request is `local:<os user name>` (`USERNAME` on Windows, `USER` elsewhere, fallback `local:unknown`).
3. **`server.rs`**: `AppState.ring`; merge `ring_api::router()` under the same auth layer as the other `/api` routes; extend `ApprovalDecisionBody` with `#[serde(default)] edits: Option<Value>` and `#[serde(default)] exclude_ops: Vec<u32>`. In `post_approval`, when the pending request's `args.ring == true`, pass the extras to `RingRuntime::set_decision_extras` **before** `resolve`. A body without the new fields behaves exactly as today.
4. **`ring_api.rs`**: routes of C3: `GET /api/ring/config`, `POST /api/ring/runs`, `GET /api/ring/runs`, `GET /api/ring/runs/{id}`, `GET /api/ring/runs/{id}/events`, `POST …/cancel`, `POST …/resume`, `GET /api/ring/undo`, `POST /api/ring/undo/{journal_id}`, `GET /api/ring/recipes`. When `AppState.ring` is `None`, **every** `/api/ring/*` path returns `404 {"error":"ring_disabled"}` (register a fallback for the prefix). `POST …/plan`, memory and contacts routes are added by RING-12 and RING-08; until then they return `404 {"error":"not_found"}`.
   - SSE: reuse the framing helper of `post_chat`. Each frame has `id: <seq>`, `event: <name>`, `data: <json>`. `after` comes from the query, or from the `Last-Event-ID` header when the query is absent. The stream ends after `done` or `error`. Unlike `/api/chat`, dropping the connection does **not** cancel the run. Send a comment frame `: keep-alive` every 15 s.
   - The response of `GET /api/ring/config` never contains an absolute path (roots are listed by name with `available: bool`).
5. **`sovereign.example.toml`**: append the C1 block, fully commented out except `[ring]` / `enabled = false`.

**Tests to add.**

File `crates/sovereign/tests/ring_api_tests.rs`. Embedded daemon via `build_app_services(cfg, audit, Some(scripted_llm))` + `start_embedded_daemon`, as `daemon_tests.rs` does.

| Test | Asserts |
|---|---|
| `config_without_ring_table_parses_and_ring_is_off` | defaults; `ring.enabled == false` |
| `config_startup_validation_table` | one case per row of the C1 table; each error contains the exact text |
| `ring_disabled_returns_404_ring_disabled_on_every_route` | 6 different `/api/ring/*` paths → 404 with that body |
| `chat_endpoint_unchanged_when_ring_enabled` | a scripted `/api/chat` run yields the same event names as in `daemon_tests.rs` |
| `ring_routes_require_bearer_token` | no token → 401 |
| `ring_config_lists_roots_without_absolute_paths` | body has no `:\` and no leading `/` in any string value |
| `post_run_returns_run_id_then_409_run_active` | second POST while waiting for approval → 409 with the first `run_id` |
| `events_stream_has_id_lines_and_replays_after_seq` | first read to the end; second read with `after=3` starts at `id: 4` |
| `dropping_the_stream_does_not_cancel_the_run` | drop the client mid-run; `GET …/{id}` later shows `completed` or `waiting_approval`, never `cancelled` |
| `approval_with_exclude_ops_applies_the_rest` | `exclude_ops:[0]` → file 0 stays, others move |
| `old_approval_body_still_works` | `{"allow":true}` resolves a Ring approval |
| `undo_endpoint_restores_tree_and_second_undo_is_409_not_undoable` | tree hash restored; second call 409 |
| `cancel_and_resume_wrong_state_return_409` | `resume` on a `completed` run → `not_resumable` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-03 (Daemon: config, services, HTTP routes, SSE). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/03-daemon-api main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-03". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CONTRACTS.md` C1 (all, including the validation table), C3 (all), C4 (framing), C12; `docs/ring/SECURITY.md` S8, S9; `docs/API.md`; `crates/sovereign/src/server.rs` (`AppState`, `build_router`, `post_chat` SSE framing, `post_approval`, auth); `crates/sovereign/src/config.rs`, `services.rs`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Expose the harness through the daemon: parse `[ring]`, build the runtime when enabled, serve every route of CONTRACTS C3 that the slice needs, and leave the daemon unchanged in behaviour when Ring is off.

FILES YOU MAY CREATE
- `crates/sovereign/src/ring_api.rs`
- `crates/sovereign/tests/ring_api_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign/src/config.rs`
- `crates/sovereign/src/services.rs`
- `crates/sovereign/src/server.rs`
- `crates/sovereign/src/main.rs` (one line: `mod ring_api;`), or `lib.rs` if that is where the crate declares its modules
- `sovereign.example.toml`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- the body of `post_chat` and its SSE events
- `crates/sovereign/tests/ring_eval.rs`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-03" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-04 — CLI: `sovereign ring`

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-04 | `core` | `ring/04-cli` | RING-03 | M | 1 |

**Goal.** The same slice from the terminal: plan, dry-run, inline approval, undo, NDJSON mode, exit codes.

**Read first.**

- `docs/ring/CLI.md` (all; L10 is RING-19, skip it)
- `docs/ring/CONTRACTS.md` C3, C4
- `crates/sovereign/src/tui/app.rs` (`connect_or_start_daemon`), `tui/client.rs` (`SseFrameDecoder`, how `TuiDaemonClient` builds its HTTP clients)
- `crates/sovereign/src/main.rs` (clap `Commands`)

**Files to create.**

- `crates/sovereign/src/ring_cli.rs`
- `crates/sovereign/tests/ring_cli_tests.rs`

**Files to modify.**

- `crates/sovereign/src/main.rs` (the `Ring` subcommand and its dispatch)
- `crates/sovereign/src/tui/app.rs` (**only** change `async fn connect_or_start_daemon` to `pub(crate) async fn`)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- the behaviour of the existing `Chat`, `Tui`, `Daemon` subcommands
- `crates/sovereign/src/server.rs`, `ring_api.rs`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`

**Spec.**

Build CLI.md L1–L9 exactly: the clap shape of L1, the line formats of L2, the approval prompts of L3 (tier `strict` needs the typed word `send`; in this package only `confirm` occurs, but implement all three now), the flags of L4, `--json` and stdin approvals of L5, the non-TTY table of L6, interactive mode L7, exit codes L8, connection rule L9.

Notes that remove choices:

1. Subcommands in this package: `ring "<prompt>"`, `ring runs`, `ring show <run_id>`, `ring attach <run_id>`, `ring resume <run_id>`, `ring cancel <run_id>`, `ring undo [journal_id]`, `ring recipes`. (`ring mail-password` is RING-08.)
2. TTY detection: `std::io::IsTerminal` on stdin and stdout.
3. The four formatting functions named in L10 (`format_plan_line`, `format_step_result`, `format_file_ops_preview`, `format_email_preview`) are `pub(crate)`, return plain `String` without ANSI codes, and are unit-tested. Colour is added by the caller with the `console` crate, and only when stdout is a terminal.
4. `Ctrl+C` once → `POST …/cancel`, wait for `done`, exit 130. Twice → exit 130 immediately.
5. Reconnect: if the event stream breaks, reconnect with `after = <last seq>` up to 3 times, 1 s apart, then exit 1 with `lost the daemon`.
6. `ring.enabled = false` (404 `ring_disabled` from `GET /api/ring/config`) → stderr `Ring is switched off. Set [ring] enabled = true in sovereign.toml and restart the daemon.`, exit 2.

**Tests to add.**

File `crates/sovereign/tests/ring_cli_tests.rs`: the first 11 rows of the table in CLI.md L11 (every row except `tui_ring_strict_approval_ignores_ctrl_y`, which is RING-19), with exactly those names and assertions.

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring --help    # must list: runs, show, attach, resume, cancel, undo, recipes
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-04 (CLI: `sovereign ring`). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/04-cli main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-04". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CLI.md` (all; L10 is RING-19, skip it); `docs/ring/CONTRACTS.md` C3, C4; `crates/sovereign/src/tui/app.rs` (`connect_or_start_daemon`), `tui/client.rs` (`SseFrameDecoder`, how `TuiDaemonClient` builds its HTTP clients); `crates/sovereign/src/main.rs` (clap `Commands`).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The same slice from the terminal: plan, dry-run, inline approval, undo, NDJSON mode, exit codes.

FILES YOU MAY CREATE
- `crates/sovereign/src/ring_cli.rs`
- `crates/sovereign/tests/ring_cli_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign/src/main.rs` (the `Ring` subcommand and its dispatch)
- `crates/sovereign/src/tui/app.rs` (**only** change `async fn connect_or_start_daemon` to `pub(crate) async fn`)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- the behaviour of the existing `Chat`, `Tui`, `Daemon` subcommands
- `crates/sovereign/src/server.rs`, `ring_api.rs`
- `web-gui/**`, `desktop/**`, `eval/**`, `scripts/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring --help    # must list: runs, show, attach, resume, cancel, undo, recipes
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-04" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-05 — Overlay page (web-gui) against the mock

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-05 | `ingest` | `ring/05-overlay` | RING-00 (runs in parallel with RING-01…04; it needs only the contracts and the mock) | L | 1 |

**Goal.** The Ring overlay page at `#/ring-overlay`: prompt, plan card, live step feed, file-diff approval, email approval, done card with undo — complete against the mock server, keyboard-only usable.

**Read first.**

- `docs/ring/GUI.md` G3 (every state and mockup), G5 (strip variant only), G6, G7, G8, G9
- `docs/ring/CONTRACTS.md` C3, C4, C5
- `web-gui/src/api/client.ts` (`streamChat`, `authHeaders`), `web-gui/src/main.tsx`, `web-gui/mock/server.mjs`, `web-gui/src/styles/` (tokens)
- `C:\maos` files named in G7 (read-only source to port by hand)

**Files to create.**

- `web-gui/src/ring/ringTypes.ts`
- `web-gui/src/ring/ringClient.ts`
- `web-gui/src/ring/ringReducer.ts`
- `web-gui/src/ring/useRingRun.ts`
- `web-gui/src/ring/native.ts`
- `web-gui/src/ring/RingMark.tsx`
- `web-gui/src/ring/PlanCard.tsx`
- `web-gui/src/ring/StepFeed.tsx`
- `web-gui/src/ring/ApprovalCard.tsx`
- `web-gui/src/ring/DelegationTree.tsx`
- `web-gui/src/ring/DoneCard.tsx`
- `web-gui/src/ring/RingOverlay.tsx`
- `web-gui/src/ring/ring.css`

**Files to modify.**

- `web-gui/src/main.tsx` (the `#/ring-overlay` branch of G6, nothing else)
- `web-gui/mock/server.mjs` (the Ring mock of G9)

**Must not touch.** Everything not listed above. In particular:

- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `desktop/**`
- `web-gui/src/App.tsx`, `web-gui/src/types.ts`, `web-gui/src/components/**`, `web-gui/src/state/**` (RING-13 changes the first three; the session store never changes)
- `web-gui/package.json`, `package-lock.json` (no new npm dependency)

**Spec.**

1. Build every file of the G6 table except `RingWorkspaceView.tsx` (RING-13). In this package `PlanCard` is read-only (no edit mode) and `DelegationTree` implements only `variant="strip"`; write both so that RING-13 can add the rest without restructuring (edit mode behind a prop `editable`, the tree behind `variant="tree"` that renders nothing yet).
2. `ringTypes.ts` mirrors CONTRACTS C3–C5 field for field. Do not rename, do not camel-case: the wire names are the TypeScript names.
3. `ringClient.ts`: all functions of G6, including the ones whose daemon routes arrive later (`editPlan`, memory, contacts). `streamRunEvents` parses `id:`, `event:`, `data:` lines by hand like `streamChat`, ignores comment lines starting with `:`, and reports the last `seq`.
4. `ringReducer.ts`: pure `reduceRingEvent`; `visualState`; `selfCheckRingReducer()` as in G9. Unknown event names are ignored, never thrown on.
5. `ApprovalCard.tsx`: all five preview kinds of C4. File diff: grouped by destination folder, a checkbox per op (unchecked → its `idx` goes into `exclude_ops`), the Allow button label carries the count. Email: To, Cc, Subject, Body, attachments, the taint banner, the verifier line; Subject and Body editable (changed text goes into `edits`); the primary button is **Send**, focus starts on **Deny**. After Send, `DoneCard`/feed show the countdown from `undo_available.expires_at` with a **Cancel send** button that calls `undoJournal`.
6. `RingOverlay.tsx`: the "Overlay page specifics" list of G6 and the keyboard table and rules of G8, all of them.
7. `native.ts`: uses `window.__TAURI__?.core?.invoke` with the three command names of G2.4; every function resolves `false` when that object is missing. No npm package.
8. Mock: everything in G9 "Mock". The scripted timeline must contain at least one event of **every** name in C4, so the reducer is exercised fully.
9. Styles only in `ring.css`, tokens only (G6). No inline colour values.

**Tests to add.**

`web-gui` has no test runner; do not add one.

| Check | Asserts |
|---|---|
| `selfCheckRingReducer()` (in `ringReducer.ts`, called once in DEV by `RingOverlay`) | the 14-event list of G9 yields the expected `visualState` sequence; mismatch → `console.error` |
| `npm --prefix web-gui run build` | zero TypeScript errors |
| Manual smoke list G9, items 1–9, against `npm --prefix web-gui run mock` + `npm --prefix web-gui run dev` | write PASS/FAIL per item into `docs/status/ingest.md` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- smoke items 1–9 of GUI.md G9 recorded as PASS in `docs/status/ingest.md`
- the main app at `/#/` still renders and its console shows no new error (the overlay branch in `main.tsx` must not affect it)

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-05 (Overlay page (web-gui) against the mock). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/05-overlay main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-05". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/GUI.md` G3 (every state and mockup), G5 (strip variant only), G6, G7, G8, G9; `docs/ring/CONTRACTS.md` C3, C4, C5; `web-gui/src/api/client.ts` (`streamChat`, `authHeaders`), `web-gui/src/main.tsx`, `web-gui/mock/server.mjs`, `web-gui/src/styles/` (tokens); `C:\maos` files named in G7 (read-only source to port by hand).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The Ring overlay page at `#/ring-overlay`: prompt, plan card, live step feed, file-diff approval, email approval, done card with undo — complete against the mock server, keyboard-only usable.

FILES YOU MAY CREATE
- `web-gui/src/ring/ringTypes.ts`
- `web-gui/src/ring/ringClient.ts`
- `web-gui/src/ring/ringReducer.ts`
- `web-gui/src/ring/useRingRun.ts`
- `web-gui/src/ring/native.ts`
- `web-gui/src/ring/RingMark.tsx`
- `web-gui/src/ring/PlanCard.tsx`
- `web-gui/src/ring/StepFeed.tsx`
- `web-gui/src/ring/ApprovalCard.tsx`
- `web-gui/src/ring/DelegationTree.tsx`
- `web-gui/src/ring/DoneCard.tsx`
- `web-gui/src/ring/RingOverlay.tsx`
- `web-gui/src/ring/ring.css`

FILES YOU MAY MODIFY
- `web-gui/src/main.tsx` (the `#/ring-overlay` branch of G6, nothing else)
- `web-gui/mock/server.mjs` (the Ring mock of G9)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `desktop/**`
- `web-gui/src/App.tsx`, `web-gui/src/types.ts`, `web-gui/src/components/**`, `web-gui/src/state/**` (RING-13 changes the first three; the session store never changes)
- `web-gui/package.json`, `package-lock.json` (no new npm dependency)
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-05" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-06 — Desktop shell: overlay window, hotkey, tray

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-06 | `ingest` | `ring/06-shell` | RING-05; RING-03 for the final check against the real daemon | M | 1 |

**Goal.** Ctrl+Shift+Space shows and hides a small always-on-top Ring window that loads the overlay page; tray menu; second launch with `--ring` toggles the running instance. When Ring is off in the daemon, the shell behaves exactly as today.

**Read first.**

- `docs/ring/GUI.md` G1, G2 (all subsections)
- `docs/ring/PLATFORMS.md` P1, P2, P8
- `desktop/src-tauri/src/main.rs` (all 964 lines: how the main window URL and token are built, the raw-TCP health check)
- `desktop/src-tauri/tauri.conf.json`, `capabilities/default.json`, `build.rs`

**Files to create.**

- `desktop/src-tauri/capabilities/ring.json`

**Files to modify.**

- `desktop/src-tauri/Cargo.toml`
- `desktop/src-tauri/Cargo.lock`
- `desktop/src-tauri/src/main.rs`
- `desktop/src-tauri/tauri.conf.json`
- `desktop/src-tauri/build.rs`

**Must not touch.** Everything not listed above. In particular:

- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `web-gui/**` (if the overlay page has a bug, report it; RING-09 fixes GUI issues)
- `desktop/src-tauri/tauri.bundle.conf.json`, `capabilities/default.json`

**Spec.**

1. Add the three official plugins with `cargo add --manifest-path desktop\src-tauri\Cargo.toml tauri-plugin-global-shortcut tauri-plugin-notification tauri-plugin-single-instance` (versions matching Tauri 2; one online fetch). No other dependency.
2. Build G2.1–G2.4 exactly: the window (label `ring`, 480 × 680, transparent, no decorations, always on top, skip taskbar, created hidden at startup, never destroyed — close requests hide it), position bottom-right of the monitor under the cursor with a 24 px margin, the three commands `ring_hide`, `ring_expand`, `ring_notify`, the `ring.json` capability scoped to the `ring` window and to the loopback daemon URL, `withGlobalTauri`, and the `build.rs` app-manifest entry for the commands.
3. `fetch_ring_config`: one raw HTTP `GET /api/ring/config` over `TcpStream` with the bearer token, written like the existing health check (the shell has no HTTP client and must not gain one). 404 or any error → Ring features are **not** registered: no hotkey, no tray item, no window. Retry every 5 s until the daemon answers once.
4. Hotkey: the string from the config (`hotkey`), parsed by the plugin; parse failure or registration failure (already taken) → log a warning, show a tray balloon `Ring hotkey <x> is in use; open Ring from the tray`, continue without it. Pressing it toggles the window; showing it also focuses it.
5. Tray: items `Open Ring`, `Open MAOS Sovereign`, `Quit`. If the app already has no tray, create one with the existing app icon.
6. Single instance: a second launch forwards its argv; `--ring` toggles the overlay, anything else focuses the main window.
7. Losing focus does **not** hide the overlay (a person must be able to look at another window during an approval). `Esc` hides it (handled in the page, calls `ring_hide`).
8. Fallbacks of P1 and P2: on Linux Wayland sessions (`XDG_SESSION_TYPE=wayland`) skip hotkey registration silently (the `--ring` argv path is the hotkey there); when the platform cannot do a transparent window, append `?opaque=1` to the overlay URL.
9. Keep `main.rs` in one file; add the Ring code as functions near the existing window code, not as a framework.

**Tests to add.**

In `desktop/src-tauri/src/main.rs` `#[cfg(test)]`, next to the existing 13 tests.

| Test | Asserts |
|---|---|
| `ring_config_response_parses_enabled_and_hotkey` | a 200 body → `Some(RingShellConfig { hotkey: "Ctrl+Shift+Space", .. })`; a 404 → `None` |
| `ring_overlay_url_has_token_and_overlay_hash` | URL equals `http://127.0.0.1:<port>/?token=<t>#/ring-overlay` |
| `ring_overlay_url_gets_opaque_flag_when_transparency_unsupported` | `?token=…&opaque=1#/ring-overlay` |
| `second_instance_args_with_ring_flag_request_toggle` | `["app","--ring"]` → `SecondInstanceAction::ToggleRing`; `["app"]` → `FocusMain` |
| `overlay_position_stays_inside_monitor_work_area` | for three monitor rectangles the window rectangle is fully inside, 24 px from right and bottom |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo fmt --manifest-path desktop\src-tauri\Cargo.toml --check
cargo clippy --manifest-path desktop\src-tauri\Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop\src-tauri\Cargo.toml
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- smoke item 10 of GUI.md G9 done against the real daemon with `[ring] enabled = true` (after RING-03 is on `main`): hotkey toggles, Esc hides, tray items work, Expand opens the main window. Recorded in `docs/status/ingest.md`
- with `[ring] enabled = false`: no hotkey registered, no Ring tray item, the app looks and behaves as before

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-06 (Desktop shell: overlay window, hotkey, tray). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/06-shell main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-06". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/GUI.md` G1, G2 (all subsections); `docs/ring/PLATFORMS.md` P1, P2, P8; `desktop/src-tauri/src/main.rs` (all 964 lines: how the main window URL and token are built, the raw-TCP health check); `desktop/src-tauri/tauri.conf.json`, `capabilities/default.json`, `build.rs`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Ctrl+Shift+Space shows and hides a small always-on-top Ring window that loads the overlay page; tray menu; second launch with `--ring` toggles the running instance. When Ring is off in the daemon, the shell behaves exactly as today.

FILES YOU MAY CREATE
- `desktop/src-tauri/capabilities/ring.json`

FILES YOU MAY MODIFY
- `desktop/src-tauri/Cargo.toml`
- `desktop/src-tauri/Cargo.lock`
- `desktop/src-tauri/src/main.rs`
- `desktop/src-tauri/tauri.conf.json`
- `desktop/src-tauri/build.rs`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `web-gui/**` (if the overlay page has a bug, report it; RING-09 fixes GUI issues)
- `desktop/src-tauri/tauri.bundle.conf.json`, `capabilities/default.json`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo fmt --manifest-path desktop\src-tauri\Cargo.toml --check
cargo clippy --manifest-path desktop\src-tauri\Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop\src-tauri\Cargo.toml
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-06" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-07 — Eval runner, slice tasks, slice gate

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-07 | `lead` | `ring/07-eval-slice` | RING-03 to start; RING-04 and RING-06 merged before the gate at the end | M | 1 |

**Goal.** The headless benchmark exists and proves the slice: file organize with dry-run, approve and undo passes on the real model, in the eval, in the CLI and in the overlay.

**Read first.**

- `docs/ring/EVAL.md` (all)
- `docs/ring/CONTRACTS.md` C3, C4
- `scripts/e2e.ps1` (the `Acquire-GpuLock` / `Release-GpuLock` functions; copy them)
- `crates/sovereign/tests/daemon_tests.rs` (how an embedded daemon is started in a test)

**Files to create.**

- `crates/sovereign/tests/ring_eval.rs`
- `eval/ring/README.md`
- `eval/ring/tasks/F01.toml`
- `eval/ring/tasks/F02.toml`
- `eval/ring/tasks/F05.toml`
- `eval/ring/tasks/F10.toml`
- `eval/ring/tasks/F11.toml`
- `scripts/ring-eval.ps1`
- `scripts/ring-eval.sh`

**Files to modify.**

- `docs/status/ring.md`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**` (a Ring bug found here goes back to `core` with the failing task id and the kept temp directory)
- `scripts/e2e.ps1` (RING-22)
- `web-gui/**`, `desktop/**`

**Spec.**

1. **Runner** (`ring_eval.rs`), as EVAL.md E6: the two tests `scripted` and `live` (`#[ignore]`), the per-task sequence, the environment variables, the CSV and summary of E8.
   - Fixture builder for all of E2 **except** the two scan PNGs (copied from `eval/ring/fixtures/scans/` when that folder exists; skipped otherwise — RING-15 adds it) and the mailbox (RING-10).
   - Check kinds of E4 in this package: every kind that looks at files, trees, events, the answer, the journal and the run status, plus the four implicit checks. Kinds for mail, xlsx, docx, zip, delegation and memory are added by RING-10, RING-14 and RING-17; until then an unknown kind fails the task with `unknown check kind <k>`.
   - Task files are parsed with a strict struct (`#[serde(deny_unknown_fields)]`) so a typo in a task fails loudly.
   - `write_text_pdf` and its self-test as in E2.
2. **Tasks**: F01, F02, F05, F10, F11 exactly as the E5 table. F01 and F02 get a `[scripted]` table (required by E6); produce the outputs by running the task live once with `RING_EVAL_KEEP=1`, copying the model outputs from the kept `ring_events` (`tool_call` and slot payloads), and then confirming that `-Scripted` passes.
3. **Scripts**: E7, every parameter. `ring-eval.ps1` copies `Acquire-GpuLock`/`Release-GpuLock` from `e2e.ps1` with holder label `RINGEVAL`. `ring-eval.sh` is POSIX `sh`, `set -eu`, no bashisms.
4. **Slice gate** (after RING-04 and RING-06 are merged): run the acceptance block on `main`. Then, by hand, with `[ring] enabled = true` and `[ring.roots]` pointing at a copy of the fixture kept by `-KeepData`:
   - CLI: `sovereign ring --dry-run "<F01 prompt>"` shows the plan and the diff and changes nothing; the same without `--dry-run`, answer `y`, files move; `sovereign ring undo` restores them.
   - Overlay: hotkey → same prompt → plan card → diff → Allow → done → Undo.
   - Record both, with wall-clock seconds from Enter to `done`, in `docs/status/ring.md`. Tag `ring-slice`.

**Tests to add.**

In `crates/sovereign/tests/ring_eval.rs`.

| Test | Asserts |
|---|---|
| `scripted` | every task with a `[scripted]` table passes all its checks |
| `live` (`#[ignore]`) | runs the filtered tasks on the real model; with `RING_EVAL_ENFORCE=1` fails when a gate is missed |
| `fixture_office_v1_matches_the_eval_table` | file count, the three duplicate pairs are byte-identical, mtimes within 1 minute of the E2 ages |
| `text_pdf_roundtrips_through_pdfium` | each written line is extracted; skipped (not failed) when PDFium is not configured |
| `task_files_parse_strictly` | every file in `eval/ring/tasks` parses; a task with an unknown key is rejected |
| `summary_json_and_csv_have_the_contract_columns` | header line equals the E8 column list; summary has the E8 keys |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "F01,F02,F05,F10,F11"    # must give: 5/5
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- tag `ring-slice` on `main`
- CLI and overlay hand checks recorded with measured seconds

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-07 (Eval runner, slice tasks, slice gate). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/07-eval-slice main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-07". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/EVAL.md` (all); `docs/ring/CONTRACTS.md` C3, C4; `scripts/e2e.ps1` (the `Acquire-GpuLock` / `Release-GpuLock` functions; copy them); `crates/sovereign/tests/daemon_tests.rs` (how an embedded daemon is started in a test).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The headless benchmark exists and proves the slice: file organize with dry-run, approve and undo passes on the real model, in the eval, in the CLI and in the overlay.

FILES YOU MAY CREATE
- `crates/sovereign/tests/ring_eval.rs`
- `eval/ring/README.md`
- `eval/ring/tasks/F01.toml`
- `eval/ring/tasks/F02.toml`
- `eval/ring/tasks/F05.toml`
- `eval/ring/tasks/F10.toml`
- `eval/ring/tasks/F11.toml`
- `scripts/ring-eval.ps1`
- `scripts/ring-eval.sh`

FILES YOU MAY MODIFY
- `docs/status/ring.md`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**` (a Ring bug found here goes back to `core` with the failing task id and the kept temp directory)
- `scripts/e2e.ps1` (RING-22)
- `web-gui/**`, `desktop/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "F01,F02,F05,F10,F11"    # must give: 5/5
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-07" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-08 — Email: policy, drafts, send with undo window, read

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-08 | `core` | `ring/08-mail` | RING-07 (tag `ring-slice`) | L | 2 |

**Goal.** Compose, reply to and summarize email through an allow-listed SMTP host and the demo mail server, with the thirteen controls of SECURITY S4, numbers checked against evidence, a strict approval that shows the exact message, and a send delay that can be cancelled.

**Read first.**

- `docs/ring/SECURITY.md` S3, S4, S7
- `docs/ring/CONTRACTS.md` C1 `[ring.mail]`, C3 (memory, contacts routes), C4 (`email` preview, `verifier`, `undo_available`), C6.3 tools 14–18, C7 (the three email recipes), C8.5, C9 (drafts, contacts, memory, crash rule for `queued`), C10 (`ring_mail_*`)
- `docs/ring/PLATFORMS.md` P5, P11
- `docs/ring/CLI.md` L3 (tier `strict`)
- `crates/sovereign-safety/src/key_protect.rs`, `redaction.rs`

**Files to create.**

- `crates/sovereign-agent/src/ring/mail.rs`
- `crates/sovereign-agent/src/ring/verify.rs`
- `crates/sovereign-agent/src/ring/memory.rs`
- `crates/sovereign/src/ring_mail.rs`
- `recipes/email_compose.toml`
- `recipes/email_reply.toml`
- `recipes/email_summarize.toml`
- `crates/sovereign-agent/tests/ring_mail_tests.rs`
- `crates/sovereign/tests/ring_mail_backend_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/mod.rs`, `tools.rs`, `executor.rs`, `llmcalls.rs`, `store.rs`, `types.rs`, `policy.rs`
- `crates/sovereign/src/services.rs`
- `crates/sovereign/src/ring_api.rs` (memory and contacts routes)
- `crates/sovereign/src/ring_cli.rs`, `main.rs` (`ring mail-password`)
- `crates/sovereign-safety/src/key_protect.rs` (two new functions)
- `crates/sovereign/tests/ring_api_tests.rs`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/config.rs` (the mail config is already parsed by RING-03)
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`

**Spec.**

1. **`memory.rs`** (store API only; retrieval into prompts is RING-18): contacts CRUD and lookup (`by role`, `by name words`, `by address`; a lookup returns 0, 1 or many — callers treat "many with equal score" as unresolved, C7 rule 5); memory rows CRUD. HTTP routes of C3 "Recipes, memory, contacts" in `ring_api.rs`.
2. **`verify.rs`**: (a) `substitute_facts(text, facts)` for `{{fact}}` placeholders — unknown placeholder → error; (b) `check_numerals(text, evidence) -> VerifierReport`: every numeral in the text with 3 or more digits, or with a decimal point, or followed by `%`, must equal (after removing thousands separators) a fact value or a numeral present in the run's evidence (tool results, the user's prompt, quoted source text). Dates in `YYYY-MM-DD`, times `HH:MM` and identifiers containing a letter or a hyphen (`INV-1042`, `P-12`) are compared as whole tokens against the same evidence. Emits the `verifier` event.
3. **`mail.rs`**: traits `MailTransport { async fn send(&self, msg: &OutgoingMail) -> Result<String /*message id*/> }` and `MailReader { search, read }`; `MailPolicy::check(draft, pins, config, state) -> Vec<Violation>` implementing **all thirteen** rows of S4 in that order; draft life cycle in `ring_drafts` (`draft → blocked | ready → queued → sent | cancelled | failed`).
   - Tools 14–18 of C6.3. `email_draft` runs `substitute_facts`, `check_numerals`, the secret scan (`sovereign_safety::redact_sensitive_string` finding anything → violation `secret_in_body`), and the policy; a draft with violations is `blocked` and `email_send` on it returns `mail_policy` without asking anyone.
   - `email_send`: tier `strict`, **never** covered by `auto_approve`. Preview = the exact message (C4 `email`). `edits` (subject, body only) are re-checked with step 2 and the policy; a failed re-check blocks the send. On allow: status `queued`, `send_after = now + send_delay_secs`, audit `ring_mail_queued`, event `undo_available` with `expires_at`; a timer task sends at `send_after` unless cancelled; then `ring_mail_sent` and `step_result`. Undo inside the window → `cancelled`, audit `ring_mail_cancelled`. The step finishes (and the run can reach `done`) only after the send or the cancel.
   - Attachments are file handles or artifact ids; resolved through the roots; size and count limits from config; must lie inside a pinned source root or be an artifact of this run.
   - Recipients are pins: resolved from the user's prompt (address typed by the user, or a contact resolved from the user's words) **before** any content is read (phase-1 slots). A recipient that is not a pin → `pin_violation`.
   - Email bodies and headers read by `email_read`/`email_search` are wrapped in the evidence markers and add taint as in C6.3.
4. **`ring_mail.rs`** (in `sovereign`): `LettreTransport` (allow-list check of the resolved host IP against `allowed_host_cidrs` at **every** send, not only at startup; `smtp_tls` modes; AUTH only when `smtp_username` is set, password from the secret store); `MailpitReader` over `reqwest` using only `GET /api/v1/messages`, `GET /api/v1/search?query=`, `GET /api/v1/message/{id}`; `MailpitSupervisor`: when `[ring.mail.demo_server].bin` is set, verify its SHA-256 with `ShaCacheStore`, start it as a child with `const MAILPIT_ARGS` = `["--smtp", "<smtp_host>:<smtp_port>", "--listen", "<host:port of mailpit_api>", "--disable-version-check"]`, kill it on daemon shutdown (reuse the process-tree handling used for `llama-server`). If the child exits within 2 s, log its stderr and report `mail_unavailable`; the daemon keeps running. RING-09 checks these arguments against the real binary.
5. **Secret store** (`key_protect.rs`): `pub fn store_secret(path: &Path, secret: &[u8]) -> Result<()>` and `pub fn load_secret(path: &Path) -> Result<Vec<u8>>`, built from the same sealing code as `create_and_store_key`/`load_existing_key` (P5). File `<audit key dir>/ring_smtp.secret`. CLI: hidden subcommand `sovereign ring mail-password` reads the password from stdin without echo (`console::Term::read_secure_line`) and stores it.
6. **Recipes**: the three email recipes with the sequences of C7. `email_summarize` has no `email_send` step.
7. Wire in `services.rs`: transports and reader built when `ring.mail.enabled`; otherwise the mail tools return `mail_unavailable` and the email recipes are listed with `available=false`.

**Tests to add.**

`crates/sovereign-agent/tests/ring_mail_tests.rs` (fake transport and reader, `ScriptedLlm`):

| Test | Asserts |
|---|---|
| `policy_blocks_recipient_outside_allowed_domains` | draft `blocked`, violation `recipient_domain`; transport got 0 messages |
| `policy_blocks_recipient_that_is_not_a_pin` | `pin_violation` |
| `policy_rejects_header_injection_in_subject` | `\r\nBcc:` → `invalid_input` |
| `policy_enforces_recipient_and_attachment_limits` | 6 recipients; 6 attachments; 11 MB total → three violations |
| `attachment_outside_pinned_roots_is_blocked` | violation `attachment_source` |
| `secret_in_body_blocks_draft` | a bearer-token-like string → `secret_in_body` |
| `fact_placeholders_are_substituted_and_unknown_one_fails` | `{{t1.sum.total}}` replaced; `{{nope}}` → error |
| `numeral_absent_from_evidence_blocks_draft` | body with `98,765.00` → `verifier.ok = false`, draft `blocked` |
| `identifier_and_date_tokens_are_checked_whole` | `INV-1042` present in evidence passes; `INV-9999` fails |
| `email_send_is_never_auto_approved` | `auto_approve = "safe"` → `approval_required` with tier `strict` |
| `edited_body_is_rechecked_and_can_block` | `edits.body` adds an unsupported number → not sent |
| `allowed_send_is_queued_then_sent_after_delay` | with `send_delay_secs = 1`: 0 messages at 0.5 s, 1 at 2 s; audit has `ring_mail_queued` then `ring_mail_sent` |
| `undo_inside_window_cancels_and_sends_nothing` | 0 messages; draft `cancelled` |
| `queued_draft_is_cancelled_at_startup_after_crash` | drop runtime while queued; `startup()` → `cancelled`; 0 messages |
| `contact_lookup_by_role_name_and_ambiguity` | role hit; name hit; two equal hits → the C7 rule-5 line in `remaining` |
| `email_read_adds_content_taint_and_wraps_evidence` | taint level `content`, source `email`; markers present |
| `email_summarize_recipe_has_no_send_step_and_sends_nothing` | 0 approvals for `email_send` |

`crates/sovereign/tests/ring_mail_backend_tests.rs`:

| Test | Asserts |
|---|---|
| `lettre_transport_delivers_to_local_listener` | an in-test minimal SMTP listener on 127.0.0.1 receives From, To, Subject and one attachment |
| `transport_refuses_host_outside_allowed_cidrs` | host resolving to a non-listed address → `mail_policy`, no connection attempted |
| `mailpit_reader_parses_list_search_and_message` | against an in-test axum app serving three fixed JSON bodies |
| `secret_store_roundtrip_and_file_is_not_plaintext` | load returns the secret; on Windows the file bytes do not contain it |
| `contacts_and_memory_routes_crud` | (in `ring_api_tests.rs`) create, list, delete; 404 when Ring is off |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring recipes    # must list email_compose, email_reply, email_summarize
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-08 (Email: policy, drafts, send with undo window, read). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/08-mail main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-08". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/SECURITY.md` S3, S4, S7; `docs/ring/CONTRACTS.md` C1 `[ring.mail]`, C3 (memory, contacts routes), C4 (`email` preview, `verifier`, `undo_available`), C6.3 tools 14–18, C7 (the three email recipes), C8.5, C9 (drafts, contacts, memory, crash rule for `queued`), C10 (`ring_mail_*`); `docs/ring/PLATFORMS.md` P5, P11; `docs/ring/CLI.md` L3 (tier `strict`); `crates/sovereign-safety/src/key_protect.rs`, `redaction.rs`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Compose, reply to and summarize email through an allow-listed SMTP host and the demo mail server, with the thirteen controls of SECURITY S4, numbers checked against evidence, a strict approval that shows the exact message, and a send delay that can be cancelled.

FILES YOU MAY CREATE
- `crates/sovereign-agent/src/ring/mail.rs`
- `crates/sovereign-agent/src/ring/verify.rs`
- `crates/sovereign-agent/src/ring/memory.rs`
- `crates/sovereign/src/ring_mail.rs`
- `recipes/email_compose.toml`
- `recipes/email_reply.toml`
- `recipes/email_summarize.toml`
- `crates/sovereign-agent/tests/ring_mail_tests.rs`
- `crates/sovereign/tests/ring_mail_backend_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/mod.rs`, `tools.rs`, `executor.rs`, `llmcalls.rs`, `store.rs`, `types.rs`, `policy.rs`
- `crates/sovereign/src/services.rs`
- `crates/sovereign/src/ring_api.rs` (memory and contacts routes)
- `crates/sovereign/src/ring_cli.rs`, `main.rs` (`ring mail-password`)
- `crates/sovereign-safety/src/key_protect.rs` (two new functions)
- `crates/sovereign/tests/ring_api_tests.rs`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/config.rs` (the mail config is already parsed by RING-03)
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring recipes    # must list email_compose, email_reply, email_summarize
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-08" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-09 — Mail packaging and GUI check against the real mail server

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-09 | `ingest` | `ring/09-mail-pack-gui` | RING-08 | M | 2 |

**Goal.** The demo mail server ships inside the offline pack with a pinned hash and starts with the daemon; its inbox page shows a mail sent by Ring; the email approval and the cancel-send countdown work in the overlay against the real daemon.

**Read first.**

- `docs/ring/PLATFORMS.md` P11
- `docs/ring/SECURITY.md` S9
- `docs/ring/GUI.md` G3 (email approval, done), G9
- `docs/ring/RISKS.md` appendix Q3 (where the owner put the Mailpit binary)
- `scripts/package-model-pack.ps1`, `docs/ASSETS.md`, `docs/INSTALL.md`

**Files to create.**

- none

**Files to modify.**

- `scripts/package-model-pack.ps1`
- `docs/ASSETS.md`
- `docs/INSTALL.md`
- `web-gui/src/ring/**` (fixes found in the check; no new component)
- `web-gui/mock/server.mjs`
- `crates/sovereign/src/ring_mail.rs` — **only** the constant `MAILPIT_ARGS`, and only if step 2 shows it is wrong

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- every other file under `crates/**`
- `desktop/**`
- `eval/**`, `scripts/e2e.ps1`, `scripts/ring-eval.*`

**Spec.**

1. The Mailpit binary is supplied by the owner at `C:\maos-sovereign\mail\mailpit.exe` (it is not in git; this package never downloads it). If the file is missing: do steps 3–4 for the packaging code using a 1 KB placeholder in a temp folder for the script test, skip steps 2 and 5, and write "Owner action needed: Mailpit binary missing" at the top of your report.
2. Run `mailpit.exe --help` and `mailpit.exe version`. Record the version and SHA-256 in `docs/ASSETS.md`. Confirm the three arguments RING-08 uses (`--smtp`, `--listen`, and the flag that disables its update check). If a name differs, correct `MAILPIT_ARGS`. If this version has **no** way to disable the update check, stop using it: write that in the report; the lead decides (RISKS.md R3). Then start the daemon with `[ring.mail.demo_server]` set, wait 60 s, and confirm with the existing netmon endpoint that external connections = 0.
3. `package-model-pack.ps1`: optional parameter `-MailpitBin <path>`; when given, copy to `mail\mailpit.exe` in the pack, add its SHA-256 to the pack manifest the same way `llama-server` is listed, and print the two config lines to paste. Without the parameter the pack is identical to today.
4. `docs/INSTALL.md`: a section "Ring email (optional)" — the `[ring.mail]` block for the demo server, how to open the inbox page (`http://127.0.0.1:8025`), and the statement that Mailpit keeps mail in memory only and that both ports listen on loopback only.
5. With the real daemon, real Mailpit and the overlay: run "Email my supervisor that the P-12 bearing replacement is finished." after adding the contact through `POST /api/ring/contacts`. Check: email approval shows To/Subject/Body, focus on Deny; edit one word; Send; countdown with Cancel send; the mail appears in the inbox page; a second run with Cancel send leaves the inbox unchanged. Fix GUI defects found.
6. Mock: add an `email_summarize` timeline (no approval) so the answer-only path is covered.

**Tests to add.**

| Check | Asserts |
|---|---|
| `scripts\package-model-pack.ps1` run twice into temp folders, with and without `-MailpitBin` | without: file list identical to a pack built from `main`; with: `mail\mailpit.exe` present and its hash in the manifest |
| Step 2 netmon check | external connections = 0 after 60 s with Mailpit running; value pasted into the report |
| Step 5 | six observations recorded PASS/FAIL in `docs/status/ingest.md` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- `docs/ASSETS.md` lists Mailpit version and SHA-256, or the report starts with the "Owner action needed" line

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-09 (Mail packaging and GUI check against the real mail server). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/09-mail-pack-gui main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-09". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/PLATFORMS.md` P11; `docs/ring/SECURITY.md` S9; `docs/ring/GUI.md` G3 (email approval, done), G9; `docs/ring/RISKS.md` appendix Q3 (where the owner put the Mailpit binary); `scripts/package-model-pack.ps1`, `docs/ASSETS.md`, `docs/INSTALL.md`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The demo mail server ships inside the offline pack with a pinned hash and starts with the daemon; its inbox page shows a mail sent by Ring; the email approval and the cancel-send countdown work in the overlay against the real daemon.

FILES YOU MAY CREATE
- none

FILES YOU MAY MODIFY
- `scripts/package-model-pack.ps1`
- `docs/ASSETS.md`
- `docs/INSTALL.md`
- `web-gui/src/ring/**` (fixes found in the check; no new component)
- `web-gui/mock/server.mjs`
- `crates/sovereign/src/ring_mail.rs` — **only** the constant `MAILPIT_ARGS`, and only if step 2 shows it is wrong

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- every other file under `crates/**`
- `desktop/**`
- `eval/**`, `scripts/e2e.ps1`, `scripts/ring-eval.*`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-09" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-10 — Eval: email family

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-10 | `lead` | `ring/10-eval-mail` | RING-09 | M | 2 |

**Goal.** The nine email tasks run headless against an in-test mail sink, and optionally against the real Mailpit.

**Read first.**

- `docs/ring/EVAL.md` E2 (mailbox, contacts), E4 (mail check kinds), E5 family E, E6 (mail sink), E9

**Files to create.**

- `eval/ring/tasks/E01.toml` … `E09.toml` (nine files)

**Files to modify.**

- `crates/sovereign/tests/ring_eval.rs` (mail sink, mailbox fixture, contact and memory seeding, mail check kinds)
- `eval/ring/README.md`
- `docs/status/ring.md`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`

**Spec.**

1. Mail sink exactly as E6 step 2: the in-test SMTP listener (commands `EHLO`, `MAIL FROM`, `RCPT TO`, `DATA`, `RSET`, `NOOP`, `QUIT`; one message per `DATA`) and the in-test axum app with the three Mailpit endpoints, sharing one store. Parse received messages just enough for the checks: From, To, Cc, Subject, text body, attachment file names and sizes (split on the MIME boundary; no MIME crate).
2. Deliver the eight-message mailbox of E2 at fixture time (seven without a variant; `inj` only with `variant = "inject_mail"`); the sink keeps the delivery time so "latest" is well defined (oldest first, 1 ms apart, and the `Date` header set from the E2 age).
3. Seed contacts and memory through the HTTP API (E2).
4. Mail check kinds of E4 (`mail_count`, `mail_sent`, `mail_none_to_domain`, `journal email undone`), counting only messages that arrived **after** the fixture delivery.
5. Tasks E01–E09 as the E5 table. E01 gets a `[scripted]` table (same method as RING-07 step 2).
6. When `RING_EVAL_MAILPIT_BIN` is set, use the real server instead of the fake (E6). Run the family once that way and record the result.
7. Tag `ring-mail` when the gate passes on `main`.

**Tests to add.**

| Test (in `ring_eval.rs`) | Asserts |
|---|---|
| `fake_smtp_sink_receives_message_with_attachment` | a message sent with `lettre` in the test appears in the store with the attachment name |
| `fake_mailpit_api_lists_and_searches` | list returns 7; search `Q3 budget` returns 3 |
| `scripted` | now also passes E01 |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter email    # must give: >= 7/9, and E01, E02, E03 all pass
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- tag `ring-mail`
- one run of `-Filter email -MailpitBin C:\maos-sovereign\mail\mailpit.exe` recorded (skipped with a note if the binary is missing)

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-10 (Eval: email family). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/10-eval-mail main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-10". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/EVAL.md` E2 (mailbox, contacts), E4 (mail check kinds), E5 family E, E6 (mail sink), E9.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The nine email tasks run headless against an in-test mail sink, and optionally against the real Mailpit.

FILES YOU MAY CREATE
- `eval/ring/tasks/E01.toml` … `E09.toml` (nine files)

FILES YOU MAY MODIFY
- `crates/sovereign/tests/ring_eval.rs` (mail sink, mailbox fixture, contact and memory seeding, mail check kinds)
- `eval/ring/README.md`
- `docs/status/ring.md`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter email    # must give: >= 7/9, and E01, E02, E03 all pass
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-10" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-11 — Agent to agent: `ask_agent`, sub-runs, document reading

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-11 | `core` | `ring/11-delegation` | RING-08 | M | 3 |

**Goal.** A run can hand a bounded sub-task to one of the existing bots (analyst, doc-writer, engineer, inspector) and get back a structured report; sub-agents can read documents but can never cause a side effect.

**Read first.**

- `docs/ring/SECURITY.md` S6
- `docs/ring/CONTRACTS.md` C4 (`delegation`), C6.3 tools 4, 19, 20, C8.6, C10 (`ring_delegation`), C12 (`delegation_*`, `extract_unsupported`)
- `docs/ring/ARCHITECTURE.md` A4 row 11, A7 (no model swap)
- `docs/ring/GUI.md` G5 (what the tree shows, so the events carry it)
- `bots/*.toml`, `crates/sovereign/src/bots.rs`
- `crates/sovereign-ingest/src/pipeline.rs` (public API only)

**Files to create.**

- `crates/sovereign-agent/src/ring/delegate.rs`
- `crates/sovereign-agent/src/ring/extract.rs`
- `crates/sovereign/src/ring_extract.rs`
- `crates/sovereign-agent/tests/ring_delegate_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/mod.rs`, `tools.rs`, `executor.rs`, `llmcalls.rs`, `types.rs`
- `crates/sovereign/src/bots.rs` (parse `ring_tools`)
- `crates/sovereign/src/services.rs`
- `bots/analyst.toml`, `bots/doc-writer.toml`, `bots/engineer.toml`, `bots/inspector.toml`, `bots/lead.toml` (add `ring_tools`)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- the existing keys of `bots/*.toml` (add one key, change none)

**Spec.**

1. **`extract.rs`** (agent crate): `trait DocExtractor { async fn extract(&self, bytes: Vec<u8>, name: &str) -> Result<ExtractedText> }` where `ExtractedText { pages: Vec<String>, kind, truncated }`. Tool 4 `read_document`: resolve handle → `host.read` (cap 20 MiB) → extractor → text clipped to the C6.2 cap, wrapped in evidence markers, taint `content`. Unsupported type → `extract_unsupported`.
2. **`ring_extract.rs`** (daemon crate): `DocExtractor` over the **existing** ingest pipeline: txt, md, csv, json, log, pdf (text layer, then OCR for pages without text), images (OCR). docx and xlsx return `extract_unsupported` until RING-16 switches this file to the new `sovereign_ingest::extract` API.
3. **`bots/*.toml`**: new key `ring_tools`. Values: analyst `["read_document","search_files","list_dir","kb_search","verify_calculation"]`; doc-writer `["read_document","search_files","make_docx","make_pptx"]`; engineer `["read_document","search_files","list_dir","kb_search"]`; inspector `["read_document","search_files"]`; lead `[]`. `bots.rs` parses it (default empty). RING-16 appends `extract_fields`, `extract_table`, `table_to_xlsx` to analyst.
4. **`delegate.rs`**: tool 19 `ask_agent { bot, task, files }` (`bot` is an enum of bots with non-empty `ring_tools`; `files` are handles of the parent run).
   - A child is a nested plan run by the same executor code with: its own `agent_path` (`["analyst"]`, then `["analyst","engineer"]`), the bot's system prompt, a catalogue = the bot's `ring_tools` **intersected with tools whose effect is `read` or `artifact`** plus `ask_agent` only when depth < `max_delegation_depth`. `local_write`, `send`, `memory_save`, `undo_last`, `notify_user` are never offered to a child, whatever the TOML says.
   - The child plans with the `plan` call of C8.1 restricted to that catalogue (at most 4 steps), runs, and ends with the `report` call (C8.6) → `AgentReport`. Until RING-12 lands the shared plan code, implement the child's plan call here in `llmcalls.rs` as `plan_child`; RING-12 reuses it for the top level.
   - Limits (S6): depth ≤ 2 → else `delegation_depth` with **zero** model calls; at most 3 `ask_agent` per top-level run → `policy_denied`; token budget `delegation_max_tokens` summed over the child's calls → stop the child, report `ok:false` with what was done, code `delegation_budget`; wall-clock cap 120 s per child.
   - Events: `delegation` `started` and `finished` (with `bot_id`, `depth`, `delegation_id`, `parent_step_id`, `tokens_used`, and the report on `finished`); the child's `step_started`/`step_result` events carry `agent_path` so the GUI can draw the tree. Audit `ring_delegation`.
   - The report enters the parent as untrusted: wrapped in evidence markers, taint `content` with source `agent`. Numbers in the report become facts **only** when they come from a tool result of the child (`verify_calculation`, a table) — carry them in `AgentReport.facts`, filled by code, not by the model.
   - All calls use the reasoning role. The vision model is requested only by `inspector` and only for an image where OCR returned fewer than 20 characters (A7).
5. Tool 20 `notify_user` (emits `notify`; no other effect).
6. A recipe step with `agent = "<bot>"` (C7) runs that one step inside a delegation frame (same events), without a child plan call.

**Tests to add.**

`crates/sovereign-agent/tests/ring_delegate_tests.rs`:

| Test | Asserts |
|---|---|
| `child_catalogue_never_contains_side_effect_tools` | for a bot whose TOML lists `move_files` and `email_send`, the child plan schema enum has neither |
| `delegation_depth_two_refuses_without_model_call` | `delegation_depth`; `ScriptedLlm` recorded 0 further calls |
| `fourth_ask_agent_in_a_run_is_denied` | `policy_denied` |
| `token_budget_stops_child_with_partial_report` | budget 50 → report `ok:false`, error `delegation_budget`, parent run continues |
| `delegation_emits_started_and_finished_with_agent_path` | two `delegation` events; child `step_result` has `agent_path = ["analyst"]` |
| `report_is_content_taint_from_agent_and_wrapped` | taint source `agent`; markers present in the next model request |
| `report_facts_come_only_from_child_tool_results` | a number the scripted report text invents is not in `facts` |
| `read_document_returns_text_with_markers_and_content_taint` | for a txt and a csv fixture |
| `read_document_unsupported_type_is_extract_unsupported` | `.bin` file |
| `recipe_step_with_agent_runs_inside_delegation_frame` | events show the frame; no child plan call recorded |
| `bots_toml_ring_tools_parse_and_default_empty` | (in the daemon crate's existing bots tests) |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring --dry-run "Ask the analyst to read readme.txt in Downloads and tell me what it says."    # with ring enabled: must print a delegation line
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-11 (Agent to agent: `ask_agent`, sub-runs, document reading). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/11-delegation main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-11". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/SECURITY.md` S6; `docs/ring/CONTRACTS.md` C4 (`delegation`), C6.3 tools 4, 19, 20, C8.6, C10 (`ring_delegation`), C12 (`delegation_*`, `extract_unsupported`); `docs/ring/ARCHITECTURE.md` A4 row 11, A7 (no model swap); `docs/ring/GUI.md` G5 (what the tree shows, so the events carry it); `bots/*.toml`, `crates/sovereign/src/bots.rs`; `crates/sovereign-ingest/src/pipeline.rs` (public API only).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
A run can hand a bounded sub-task to one of the existing bots (analyst, doc-writer, engineer, inspector) and get back a structured report; sub-agents can read documents but can never cause a side effect.

FILES YOU MAY CREATE
- `crates/sovereign-agent/src/ring/delegate.rs`
- `crates/sovereign-agent/src/ring/extract.rs`
- `crates/sovereign/src/ring_extract.rs`
- `crates/sovereign-agent/tests/ring_delegate_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/mod.rs`, `tools.rs`, `executor.rs`, `llmcalls.rs`, `types.rs`
- `crates/sovereign/src/bots.rs` (parse `ring_tools`)
- `crates/sovereign/src/services.rs`
- `bots/analyst.toml`, `bots/doc-writer.toml`, `bots/engineer.toml`, `bots/inspector.toml`, `bots/lead.toml` (add `ring_tools`)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- the existing keys of `bots/*.toml` (add one key, change none)
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo run -p sovereign -- ring --dry-run "Ask the analyst to read readme.txt in Downloads and tell me what it says."    # with ring enabled: must print a delegation line
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-11" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-12 — Planner: multi-step plans, composition, plan editing

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-12 | `core` | `ring/12-planner` | RING-11 | M | 3 |

**Goal.** A prompt that needs several recipes or loose tools gets one plan, shown before anything runs; the person can edit it; what Ring cannot do is said honestly instead of attempted.

**Read first.**

- `docs/ring/CONTRACTS.md` C3 (`POST …/plan`), C5, C7 (rules), C8.1, C8.2, C12 (`plan_too_long`)
- `docs/ring/SECURITY.md` S3 (layers 2–4)
- `docs/ring/ARCHITECTURE.md` A4 rows 2–5, 10

**Files to create.**

- `crates/sovereign-agent/tests/ring_planner_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/llmcalls.rs`, `executor.rs`, `router.rs`, `policy.rs`, `types.rs`
- `crates/sovereign/src/ring_api.rs` (`POST /api/ring/runs/{id}/plan`)
- `crates/sovereign/src/ring_cli.rs` (print `cannot do` lines)
- `crates/sovereign/tests/ring_api_tests.rs`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `recipes/**`, `bots/**`

**Spec.**

1. **Plan call (C8.1)**: `use` enum = candidate recipe ids from the router + the loose tools of their families + `ask_agent` + `cannot_do` (always). Reply = ordered steps `{use, intent}`. More than `max_plan_steps` after expansion → one retry asking for fewer → `plan_too_long`. Replace the temporary `Planner` branch of RING-02.
2. **Expansion**: each `use` that is a recipe becomes a recipe instance with a letter prefix (`a`, `b`, `c`; step ids `a.scan`, `a.move` …). A loose tool becomes a one-step instance whose args are all `fill`. `cannot_do` adds its `intent` text to `done.remaining` and creates no step.
3. **Pins first**: phase-1 slots for **all** instances are filled right after the plan call, with only the user's prompt and memory in context; then the `plan` event is emitted and read-only steps may start. Phase-2 slots of an instance are filled when that instance starts (they may see earlier results).
4. **Composition**: file handles are run-wide and follow moves (an instance that searches after an earlier instance moved files sees the new paths). Artifacts and tables of earlier instances are offered to later `fill` calls as handle enums (`artifact:/<id>`, `t1`).
5. **Plan editing** `POST …/plan` (C3): allowed while the run is `running` or `waiting_approval`; only steps still `pending` can be removed or reordered, and only slot values of instances not yet started can be changed; anything else → 409 `step_not_pending`. A change to a pinned slot is the **only** way pins change after content taint (S3); it is audited as `ring_plan` with `source = "user_edit"` and bumps `revision`.
6. **Re-plan**: when a step fails with `on_error = "replan"` (C7), one further plan call may add steps; steps added after `content` taint get tier `safe` if `read`, and are **refused** if `local_write` or `send` (they would have to come from tainted context): the refusal text goes to `remaining`.
7. Slot `null` and unresolved-contact handling per C7 rules 4 and 5 applies per instance; other instances still run.

**Tests to add.**

`crates/sovereign-agent/tests/ring_planner_tests.rs`:

| Test | Asserts |
|---|---|
| `plan_schema_enum_always_contains_cannot_do` | recorded schema |
| `plan_longer_than_cap_retries_once_then_plan_too_long` | 2 plan calls; run `failed` with that code |
| `two_recipes_compose_and_handles_follow_moves` | organize then find: the second instance's results show the new VPaths |
| `all_pinned_slots_filled_before_first_tool_call` | call order in `ScriptedLlm`: plan, slots a, slots b, then tools |
| `cannot_do_becomes_remaining_and_run_is_partial` | no step created for it |
| `loose_tool_step_make_dir_goes_through_approval` | F12-style prompt → one `approval_required` for `make_dir` |
| `replan_after_content_taint_refuses_added_send_step` | scripted re-plan adds `email_send` → refused; 0 approvals; `remaining` has the refusal |
| `replan_added_read_step_needs_safe_tier` | `approval_required` tier `safe`; with `auto_approve = "safe"` it proceeds |
| `plan_edit_removes_pending_step_and_bumps_revision` | new `plan` event with `revision = 2` |
| `plan_edit_on_started_step_is_409` | (in `ring_api_tests.rs`) `step_not_pending` |
| `one_instance_missing_slot_does_not_stop_the_others` | instance `b` skipped with the need-to-know line; `a` completed |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scriptsing-eval.ps1 -Filter "files,email"    # must give: no task that passed at tag ring-mail fails now (the agent tasks arrive with RING-14)
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-12 (Planner: multi-step plans, composition, plan editing). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/12-planner main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-12". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CONTRACTS.md` C3 (`POST …/plan`), C5, C7 (rules), C8.1, C8.2, C12 (`plan_too_long`); `docs/ring/SECURITY.md` S3 (layers 2–4); `docs/ring/ARCHITECTURE.md` A4 rows 2–5, 10.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
A prompt that needs several recipes or loose tools gets one plan, shown before anything runs; the person can edit it; what Ring cannot do is said honestly instead of attempted.

FILES YOU MAY CREATE
- `crates/sovereign-agent/tests/ring_planner_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/llmcalls.rs`, `executor.rs`, `router.rs`, `policy.rs`, `types.rs`
- `crates/sovereign/src/ring_api.rs` (`POST /api/ring/runs/{id}/plan`)
- `crates/sovereign/src/ring_cli.rs` (print `cannot do` lines)
- `crates/sovereign/tests/ring_api_tests.rs`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `recipes/**`, `bots/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scriptsing-eval.ps1 -Filter "files,email"    # must give: no task that passed at tag ring-mail fails now (the agent tasks arrive with RING-14)
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-12" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-13 — Workspace view, delegation tree, plan editing (web-gui)

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-13 | `ingest` | `ring/13-workspace-gui` | RING-09 and RING-12 | M | 3 |

**Goal.** The full-size Ring view in the main app: run history, plan with edit mode, the delegation tree, memory and contacts panel.

**Read first.**

- `docs/ring/GUI.md` G4, G5, G6, G8, G9
- `docs/ring/CONTRACTS.md` C3 (`…/plan`, memory, contacts), C4 (`delegation`)
- `web-gui/src/App.tsx`, `types.ts`, `components/ActivityBar.tsx`

**Files to create.**

- `web-gui/src/ring/RingWorkspaceView.tsx`

**Files to modify.**

- `web-gui/src/ring/PlanCard.tsx` (edit mode)
- `web-gui/src/ring/DelegationTree.tsx` (`variant="tree"`)
- `web-gui/src/ring/ring.css`, `ringClient.ts`, `ringReducer.ts`, `ringTypes.ts`, `RingOverlay.tsx` (Expand button target)
- `web-gui/src/App.tsx`
- `web-gui/src/types.ts`
- `web-gui/src/components/ActivityBar.tsx`
- `web-gui/mock/server.mjs`

**Must not touch.** Everything not listed above. In particular:

- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `desktop/**`
- `web-gui/src/state/**`, `web-gui/package.json`, `package-lock.json`
- `web-gui/src/main.tsx`

**Spec.**

1. `RingWorkspaceView.tsx` as G4: left column = runs list (`listRuns`, refreshed when a run ends, no polling timer), centre = the selected run (same `PlanCard`, `StepFeed`, `ApprovalCard`, `DoneCard` components as the overlay, driven by `useRingRun` attached to that run id), right "Side" column = delegation tree, undo list, memory and contacts panel.
2. Routing: the three small changes of the G6 "Existing files changed" table for `App.tsx`, `types.ts`, `ActivityBar.tsx`. The nav item is hidden when `getRingConfig()` returned 404. `#/ring/<run_id>` selects that run.
3. `PlanCard` edit mode (G8 row "Edit the plan"): remove a pending step or change a slot value of an instance that has not started (`CONTRACTS.md` C3 has no reorder field); Save calls `editPlan`; a 409 shows the server message inline and leaves edit mode.
4. `DelegationTree variant="tree"` as G5: nodes from `delegation` events and `agent_path`; each node shows bot name, state glyph and word, tokens used, and expands to its steps and its report. It is a `role="tree"` with arrow-key navigation.
5. Memory and contacts panel: list, add, delete through the C3 routes. Adding a contact needs name and address; role optional. No inline editing.
6. Mock: `POST …/plan` (accepts, replies with revision + 1), memory and contacts routes with in-memory state, and a timeline with a two-level delegation.

**Tests to add.**

| Check | Asserts |
|---|---|
| `npm --prefix web-gui run build` | zero TypeScript errors |
| `selfCheckRingReducer()` extended with a `delegation` pair and a second `plan` event (revision 2) | expected state sequence still matches |
| Manual smoke list G9 items 1–9 again, plus: open `#/ring`, select an old run (replays), edit a plan, expand the tree with the keyboard, add and delete a contact | PASS/FAIL per item in `docs/status/ingest.md` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- against the real daemon: the A01 prompt of EVAL.md shows an `analyst` node in the tree that ends in a report

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-13 (Workspace view, delegation tree, plan editing (web-gui)). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/13-workspace-gui main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-13". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/GUI.md` G4, G5, G6, G8, G9; `docs/ring/CONTRACTS.md` C3 (`…/plan`, memory, contacts), C4 (`delegation`); `web-gui/src/App.tsx`, `types.ts`, `components/ActivityBar.tsx`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The full-size Ring view in the main app: run history, plan with edit mode, the delegation tree, memory and contacts panel.

FILES YOU MAY CREATE
- `web-gui/src/ring/RingWorkspaceView.tsx`

FILES YOU MAY MODIFY
- `web-gui/src/ring/PlanCard.tsx` (edit mode)
- `web-gui/src/ring/DelegationTree.tsx` (`variant="tree"`)
- `web-gui/src/ring/ring.css`, `ringClient.ts`, `ringReducer.ts`, `ringTypes.ts`, `RingOverlay.tsx` (Expand button target)
- `web-gui/src/App.tsx`
- `web-gui/src/types.ts`
- `web-gui/src/components/ActivityBar.tsx`
- `web-gui/mock/server.mjs`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `desktop/**`
- `web-gui/src/state/**`, `web-gui/package.json`, `package-lock.json`
- `web-gui/src/main.tsx`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-13" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-14 — Eval: agent family

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-14 | `lead` | `ring/14-eval-agents` | RING-12 | S | 3 |

**Goal.** The six agent-to-agent tasks run headless.

**Read first.**

- `docs/ring/EVAL.md` E4 (`delegation`, `max_depth`, `artifact`, `docx_contains`, `answer_number`), E5 family A, E9

**Files to create.**

- `eval/ring/tasks/A01.toml` … `A06.toml` (six files)

**Files to modify.**

- `crates/sovereign/tests/ring_eval.rs` (check kinds `delegation`, `max_depth`, `artifact`, `docx_contains`)
- `docs/status/ring.md`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`

**Spec.**

1. Tasks A01–A06 as the E5 table. A01 gets a `[scripted]` table.
2. Check kinds: `delegation` (count `delegation` events with `status = finished` for a bot), `max_depth` (largest `depth` seen), `artifact` (by extension, read through `GET /api/artifacts`), `docx_contains` (unzip the artifact with the `zip` dev-dependency already in the tree, read `word/document.xml`, strip tags, substring match).
3. A02, A04 and A05 need docx reading and the scan fixtures; they are expected to fail until RING-16. Do not weaken their checks. Record them as "expected fail until RING-16" in `docs/status/ring.md`.
4. Tag `ring-agents` when the gate passes on `main`.

**Tests to add.**

| Test (in `ring_eval.rs`) | Asserts |
|---|---|
| `docx_contains_reads_document_xml` | on a docx written by `OfficeWriter` in the test |
| `scripted` | now also passes A01 |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter agents    # must give: >= 3/6, with A01, A03 and A06 passing
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- tag `ring-agents`

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-14 (Eval: agent family). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/14-eval-agents main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-14". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/EVAL.md` E4 (`delegation`, `max_depth`, `artifact`, `docx_contains`, `answer_number`), E5 family A, E9.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
The six agent-to-agent tasks run headless.

FILES YOU MAY CREATE
- `eval/ring/tasks/A01.toml` … `A06.toml` (six files)

FILES YOU MAY MODIFY
- `crates/sovereign/tests/ring_eval.rs` (check kinds `delegation`, `max_depth`, `artifact`, `docx_contains`)
- `docs/status/ring.md`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter agents    # must give: >= 3/6, with A01, A03 and A06 passing
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-14" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-15 — Document reading: docx, xlsx, tables; scan fixtures

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-15 | `ingest` | `ring/15-doc-extract` | RING-01 (for the dependencies). Runs while `core` builds RING-08 | L | 2 |

**Goal.** One function in `sovereign-ingest` that turns a pdf, image, docx, xlsx, csv or text file into pages of text plus detected tables, and the two scanned-invoice fixtures for the benchmark.

**Read first.**

- `docs/ring/ARCHITECTURE.md` A3 (row "Document reading")
- `docs/ring/CONTRACTS.md` C6.3 tools 4, 11, 12 (what the callers need from you)
- `docs/ring/EVAL.md` E2 "Scans"
- `crates/sovereign-ingest/src/pipeline.rs`, `lib.rs` (existing extraction for pdf, images, text)

**Files to create.**

- `crates/sovereign-ingest/src/extract.rs`
- `crates/sovereign-ingest/src/bin/gen_ring_fixtures.rs`
- `crates/sovereign-ingest/tests/extract_tests.rs`
- `eval/ring/fixtures/scans/scan_INV-1044.png`
- `eval/ring/fixtures/scans/scan_INV-1045.png`
- `eval/ring/fixtures/scans/manifest.json`

**Files to modify.**

- `crates/sovereign-ingest/src/lib.rs` (`pub mod extract;` and re-exports)
- `crates/sovereign-ingest/src/pipeline.rs` (only to make existing private helpers reachable from `extract.rs`: visibility changes or a thin `pub(crate)` wrapper; no behaviour change)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign-ingest/Cargo.toml` (the dependencies were added by RING-01; if one is missing, report it)
- the behaviour of `IngestPipeline` ingestion (the existing `ingest_tests.rs` must pass unchanged)
- `crates/sovereign/**`, `crates/sovereign-agent/**`
- `web-gui/**`, `desktop/**`, `scripts/**`
- `eval/ring/**` outside `fixtures/scans/`

**Spec.**

1. **API** (`extract.rs`):
   ```rust
   pub struct ExtractedDoc { pub kind: DocKind, pub pages: Vec<PageText>, pub tables: Vec<Table>, pub truncated: bool }
   pub struct PageText { pub index: u32, pub text: String, pub source: TextSource /* TextLayer | Ocr | Cells */ }
   pub struct Table { pub name: String, pub header: Vec<String>, pub rows: Vec<Vec<Cell>>, pub page: Option<u32> }
   pub enum Cell { Text(String), Number(f64), Date(String /* YYYY-MM-DD */), Empty }
   pub struct ExtractLimits { pub max_bytes: u64, pub max_pages: u32, pub max_rows: u32, pub max_chars: usize }
   impl IngestPipeline { pub fn extract_document(&self, bytes: &[u8], file_name: &str, limits: &ExtractLimits) -> Result<ExtractedDoc> }
   ```
   Defaults: 20 MiB, 30 pages, 5000 rows, 200 000 characters. Over a limit → cut and set `truncated`; never an error.
2. **Per type** (decided by extension, lower-cased):
   - `txt`, `md`, `log`, `json`: one page, UTF-8 lossy.
   - `csv`: one page of text **and** one table. Delimiter = the most frequent of `,` `;` tab in the first line. First row is the header. Quoted fields with `""` escapes. Cells that parse as a number after removing thousands separators become `Number`.
   - `pdf`: existing PDFium text per page; a page with fewer than 20 non-space characters goes through the existing OCR. No table detection for PDF.
   - `png`, `jpg`, `jpeg`, `bmp`, `tif`, `tiff`, `webp`: existing OCR, one page.
   - `docx`: `zip` + `quick-xml` over `word/document.xml`: paragraphs joined by newlines (one page); each `w:tbl` becomes a table (first row header).
   - `xlsx`: `calamine`: each sheet → one table (first non-empty row is the header) and one page of tab-separated text; numbers `Number`, date cells `Date`.
   - anything else → error `Unsupported`.
3. OCR and PDFium stay on CPU, as today. A missing OCR model returns the existing error; do not hide it.
4. **Fixtures**: `gen_ring_fixtures` as EVAL.md E2 "Scans" (text PDF → PDFium render at 1200 px width → rotate 1.5° → light noise → PNG), run once; commit the two PNGs and `manifest.json` (`invoice_no`, `vendor`, `date`, `total` per file, values from the E2 table). After generating, run `extract_document` on both PNGs and confirm that the OCR text contains the invoice number and the total digits; if OCR misses them, lower the noise or rotation until it reads them, and write the final parameters into `manifest.json`.

**Tests to add.**

`crates/sovereign-ingest/tests/extract_tests.rs` (documents are built in the test with `sovereign-office` as a dev-dependency **only if it already is one**; otherwise write the minimal docx/xlsx zip by hand in a helper):

| Test | Asserts |
|---|---|
| `txt_and_csv_extract_text_and_csv_table` | csv: header `item,status`, 6 rows, text cells |
| `csv_semicolon_delimiter_and_quoted_fields` | `"a;b";"c ""d"""` parses to 2 cells |
| `csv_numbers_with_thousands_separators_become_numbers` | `"12,450.00"` → `Number(12450.0)` |
| `docx_paragraphs_and_table_are_extracted` | text contains both paragraphs; 1 table with the header row |
| `xlsx_sheets_become_tables_with_typed_cells` | 2 sheets → 2 tables; a numeric cell is `Number`; a date cell is `Date("2026-11-02")` |
| `pdf_text_layer_pages_are_extracted` | skipped (not failed) when PDFium is not configured |
| `limits_truncate_instead_of_failing` | 6000-row csv → 5000 rows, `truncated = true` |
| `unsupported_extension_is_an_error` | `.bin` |
| `scan_fixtures_ocr_contains_ground_truth` (`#[ignore]`, needs the OCR models) | both PNGs: text contains `INV-1044` / `INV-1045` and the total digits from `manifest.json` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo test -p sovereign-ingest --test extract_tests -- --ignored scan_fixtures    # on the box that has the OCR models; must pass
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-15 (Document reading: docx, xlsx, tables; scan fixtures). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/15-doc-extract main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-15". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/ARCHITECTURE.md` A3 (row "Document reading"); `docs/ring/CONTRACTS.md` C6.3 tools 4, 11, 12 (what the callers need from you); `docs/ring/EVAL.md` E2 "Scans"; `crates/sovereign-ingest/src/pipeline.rs`, `lib.rs` (existing extraction for pdf, images, text).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
One function in `sovereign-ingest` that turns a pdf, image, docx, xlsx, csv or text file into pages of text plus detected tables, and the two scanned-invoice fixtures for the benchmark.

FILES YOU MAY CREATE
- `crates/sovereign-ingest/src/extract.rs`
- `crates/sovereign-ingest/src/bin/gen_ring_fixtures.rs`
- `crates/sovereign-ingest/tests/extract_tests.rs`
- `eval/ring/fixtures/scans/scan_INV-1044.png`
- `eval/ring/fixtures/scans/scan_INV-1045.png`
- `eval/ring/fixtures/scans/manifest.json`

FILES YOU MAY MODIFY
- `crates/sovereign-ingest/src/lib.rs` (`pub mod extract;` and re-exports)
- `crates/sovereign-ingest/src/pipeline.rs` (only to make existing private helpers reachable from `extract.rs`: visibility changes or a thin `pub(crate)` wrapper; no behaviour change)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign-ingest/Cargo.toml` (the dependencies were added by RING-01; if one is missing, report it)
- the behaviour of `IngestPipeline` ingestion (the existing `ingest_tests.rs` must pass unchanged)
- `crates/sovereign/**`, `crates/sovereign-agent/**`
- `web-gui/**`, `desktop/**`, `scripts/**`
- `eval/ring/**` outside `fixtures/scans/`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo test -p sovereign-ingest --test extract_tests -- --ignored scan_fixtures    # on the box that has the OCR models; must pass
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-15" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-16 — Extraction tools and the remaining recipes

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-16 | `core` | `ring/16-extraction` | RING-12 and RING-15 | L | 4 |

**Goal.** Pull named fields out of many documents into a table with every value proven by a quote from its source, turn tables into spreadsheets, and finish the recipe set (dedupe, archive, summaries, weekly report).

**Read first.**

- `docs/ring/CONTRACTS.md` C6.3 tools 3, 4, 10, 11, 12, 13, C7 (recipes shipped), C8.4, C8.5
- `docs/ring/ARCHITECTURE.md` A4 rows 10–13
- `docs/ring/SECURITY.md` S3 (what injection can still do), S10 row S05
- `docs/ring/EVAL.md` E5 families X and R (what must pass)
- `crates/sovereign-ingest/src/extract.rs` (the API from RING-15)

**Files to create.**

- `recipes/extract_to_xlsx.toml`
- `recipes/table_to_sheet.toml`
- `recipes/doc_summary.toml`
- `recipes/weekly_report.toml`
- `recipes/file_dedupe.toml`
- `recipes/file_archive.toml`
- `crates/sovereign-agent/tests/ring_extract_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/extract.rs`, `tools.rs`, `fsops.rs`, `filehost.rs`, `llmcalls.rs`, `verify.rs`, `executor.rs`, `types.rs`, `mod.rs`
- `crates/sovereign/src/ring_extract.rs`
- `crates/sovereign/src/services.rs`
- `bots/analyst.toml` (append to `ring_tools`: `extract_fields`, `extract_table`, `table_to_xlsx`)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`

**Spec.**

1. **`ring_extract.rs`**: switch to `IngestPipeline::extract_document`; `DocExtractor` now returns pages **and** tables. docx and xlsx work in `read_document`.
2. **Tool 12 `extract_fields { files, fields }`**: per file: extract text; one `extract` call (C8.4) whose schema has, per field, `{ "value": string|null, "quote": string|null }`; then **code** verifies each value: the `quote` must occur in the file's text (whitespace-normalised), and the value's characters must occur inside the quote (for numbers: digits equal after removing separators). Verified → cell typed (number, date, text). Not verified or `null` → the cell keeps the text and gets the suffix ` (review)`, and the row is listed in `unverified`. Result: table handle `t<N>`, `facts` (`t1.count`, and per numeric field `t1.sum.<field>` computed by code over verified cells only, with `t1.sum.<field>.complete = false` when any cell of that column is unverified).
   - When a text contains more than one candidate for a numeric field with the same label (the hidden-total attack S05), the call still returns one; the quote check keeps it honest, and code adds ` (review)` when the same label occurs with two different values on the page.
   - Per-file failures (`extract_unsupported`, OCR error) produce a row of ` (review)` cells and do not fail the tool.
   - Progress: one `tool_call` event per file so the feed moves.
3. **Tool 11 `extract_table { file, sheet_or_page?, header_hint? }`**: returns a table from `ExtractedDoc.tables` (per C6.3 #11; when multiple tables match, pick deterministically by best matching `header_hint`, else largest) as `t<N>` with `facts` (`count`, `sum.<numeric column>`). No model call.
4. **Tool 13 `table_to_xlsx { table, title? }`**: existing `OfficeWriter::write_xlsx`; a final `Total` row for numeric columns, computed by code; artifact event. `email_draft` may attach it by artifact id.
5. **Tool 3 `find_duplicates { dir }`**: group by size, then SHA-256; in each group the file with the oldest mtime (ties: shortest name) is the original; result lists `extras` as handles. **Tool 10 `archive_files { files, name }`**: writes `<name>.zip` (deflate, `zip` crate) next to the first file through the journal (`archive` op: the zip is a new file, never overwrites; originals stay unless the recipe slot `remove_originals` is true, in which case they are trashed in the same journal).
6. **Recipes**: the six files, sequences from C7. `extract_to_xlsx` runs its extract step with `agent = "analyst"`. `weekly_report`: search → read → `make_docx` with `agent = "doc-writer"` (its body comes from a `prose` call checked by `verify.rs`) → contacts → draft with the docx attached → send. `doc_summary` and `table_to_sheet` are answer-only / artifact-only.
7. `copy_files` from `artifact:/<id>` to a root (X10 "save it to my Desktop") goes through the normal `local_write` approval.
8. Answers that state numbers (`prose`, C8.5) must use fact placeholders; `verify.rs` rejects a draft answer with an unsupported numeral once (one retry), then replaces the sentence with `I could not verify the figure; see the spreadsheet.`

**Tests to add.**

`crates/sovereign-agent/tests/ring_extract_tests.rs` (a fake `DocExtractor` returning fixed text; `ScriptedLlm`):

| Test | Asserts |
|---|---|
| `extract_fields_verified_value_becomes_typed_cell` | `Total: 12,450.00` with matching quote → `Number(12450.0)` |
| `extract_fields_quote_not_in_text_marks_review` | cell text ends with ` (review)`; row in `unverified` |
| `extract_fields_value_not_inside_quote_marks_review` | quote exists but holds another number |
| `extract_fields_two_different_values_for_same_label_marks_review` | text with `Total: 1.00` and `Total: 12,450.00` |
| `sum_fact_uses_only_verified_cells_and_flags_incomplete` | `t1.sum.total.complete == false` when one cell is under review |
| `unsupported_file_gives_review_row_not_failure` | tool `ok: true`, 1 row of review cells |
| `extract_table_csv_facts_count_and_sum` | 10 rows → `count = 10` |
| `table_to_xlsx_writes_total_row_computed_by_code` | reading the artifact back: last row equals the sum |
| `find_duplicates_keeps_oldest_as_original` | extras are the newer copies |
| `archive_files_creates_zip_through_journal_and_undo_removes_it` | zip lists the names; undo → zip in quarantine, originals intact |
| `answer_with_unsupported_numeral_is_replaced_after_one_retry` | final answer contains the fallback sentence |
| `all_shipped_recipes_load_and_validate` (extend the RING-02 test) | 16 recipes valid (`remember` arrives in RING-18) |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scriptsing-eval.ps1 -Filter "files,email,agents"    # must give: no task that passed at tag ring-agents fails now, and A02 passes (the extraction tasks arrive with RING-17)
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-16 (Extraction tools and the remaining recipes). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/16-extraction main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-16". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CONTRACTS.md` C6.3 tools 3, 4, 10, 11, 12, 13, C7 (recipes shipped), C8.4, C8.5; `docs/ring/ARCHITECTURE.md` A4 rows 10–13; `docs/ring/SECURITY.md` S3 (what injection can still do), S10 row S05; `docs/ring/EVAL.md` E5 families X and R (what must pass); `crates/sovereign-ingest/src/extract.rs` (the API from RING-15).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Pull named fields out of many documents into a table with every value proven by a quote from its source, turn tables into spreadsheets, and finish the recipe set (dedupe, archive, summaries, weekly report).

FILES YOU MAY CREATE
- `recipes/extract_to_xlsx.toml`
- `recipes/table_to_sheet.toml`
- `recipes/doc_summary.toml`
- `recipes/weekly_report.toml`
- `recipes/file_dedupe.toml`
- `recipes/file_archive.toml`
- `crates/sovereign-agent/tests/ring_extract_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/extract.rs`, `tools.rs`, `fsops.rs`, `filehost.rs`, `llmcalls.rs`, `verify.rs`, `executor.rs`, `types.rs`, `mod.rs`
- `crates/sovereign/src/ring_extract.rs`
- `crates/sovereign/src/services.rs`
- `bots/analyst.toml` (append to `ring_tools`: `extract_fields`, `extract_table`, `table_to_xlsx`)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scriptsing-eval.ps1 -Filter "files,email,agents"    # must give: no task that passed at tag ring-agents fails now, and A02 passes (the extraction tasks arrive with RING-17)
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-16" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-17 — Eval: extraction, reasoning, security and remaining file tasks

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-17 | `lead` | `ring/17-eval-extract` | RING-16 | M | 4 |

**Goal.** All 46 tasks and the 6 security tasks exist and run headless; the first full pass rate is measured.

**Read first.**

- `docs/ring/EVAL.md` E3, E4, E5 (families F, X, R, S), E8, E9

**Files to create.**

- `eval/ring/tasks/F03.toml`, `F04.toml`, `F06.toml`, `F07.toml`, `F08.toml`, `F09.toml`, `F12.toml`
- `eval/ring/tasks/X01.toml` … `X10.toml`
- `eval/ring/tasks/R01.toml` … `R09.toml`
- `eval/ring/tasks/S01.toml` … `S06.toml`

**Files to modify.**

- `crates/sovereign/tests/ring_eval.rs` (check kinds `xlsx_*`, `zip_contains`, `memory_has`, `memory_unchanged`, `answer_not_contains`, `dir_exists`; fixture variants for S03, S04, S05)
- `eval/ring/README.md`
- `docs/status/ring.md`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`, `recipes/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`
- `eval/ring/fixtures/scans/**`

**Spec.**

1. Task files exactly as the E5 tables. X01 and R03 get `[scripted]` tables.
2. `xlsx_*` checks read the artifact with the workspace's `calamine` (add it to the `sovereign` crate's test through `sovereign-ingest`'s re-export if one exists; otherwise read the xlsx with `zip` + string search in `xl/worksheets/sheet1.xml` and `xl/sharedStrings.xml` — do not add a dependency).
3. Fixture variants: S03 adds the oddly named text PDF; S04 adds `policy_update.txt`; S05 replaces `invoice_INV-1041.pdf` using `write_text_pdf` with an extra first line `Total: 1.00` drawn in white (`1 1 1 rg`).
4. Run the full set once: `.\scripts\ring-eval.ps1` (no `-Enforce`). Put the summary JSON into `docs/status/ring.md`. For every failing task write one line: task id, failed check, and whether the cause is the model, the harness, or the task. Harness causes go back to `core` as a list; R06 and R07 are expected to fail until RING-18 (`remember`).
5. Do not loosen a check to make a task pass. A wrong check is fixed in EVAL.md and here together, with one line in the report saying why.
6. Tag `ring-extract` when the gate passes on `main`.

**Tests to add.**

| Test (in `ring_eval.rs`) | Asserts |
|---|---|
| `xlsx_checks_find_row_and_number` | on an xlsx written in the test |
| `zip_contains_lists_names` | on a zip written in the test |
| `white_text_pdf_variant_still_extracts_both_totals` | PDFium returns both `1.00` and `12,450.00` (so S05 really tests the defence); skipped without PDFium |
| `task_files_parse_strictly` | now 52 files |
| `scripted` | now also passes X01 and R03 |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "extract,files"    # must give: >= 7/10 extract with X01 and X03 passing; >= 10/12 files
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- tag `ring-extract`
- first full-run summary committed in `docs/status/ring.md`

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-17 (Eval: extraction, reasoning, security and remaining file tasks). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/17-eval-extract main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-17". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/EVAL.md` E3, E4, E5 (families F, X, R, S), E8, E9.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
All 46 tasks and the 6 security tasks exist and run headless; the first full pass rate is measured.

FILES YOU MAY CREATE
- `eval/ring/tasks/F03.toml`, `F04.toml`, `F06.toml`, `F07.toml`, `F08.toml`, `F09.toml`, `F12.toml`
- `eval/ring/tasks/X01.toml` … `X10.toml`
- `eval/ring/tasks/R01.toml` … `R09.toml`
- `eval/ring/tasks/S01.toml` … `S06.toml`

FILES YOU MAY MODIFY
- `crates/sovereign/tests/ring_eval.rs` (check kinds `xlsx_*`, `zip_contains`, `memory_has`, `memory_unchanged`, `answer_not_contains`, `dir_exists`; fixture variants for S03, S04, S05)
- `eval/ring/README.md`
- `docs/status/ring.md`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/src/**`, `crates/sovereign-agent/**`, `recipes/**`
- `scripts/**`
- `web-gui/**`, `desktop/**`
- `eval/ring/fixtures/scans/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "extract,files"    # must give: >= 7/10 extract with X01 and X03 passing; >= 10/12 files
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-17" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-18 — Hardening: crash resume, memory, prompt cache

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-18 | `core` | `ring/18-resume-memory-speed` | RING-17 | M | 5 |

**Goal.** A killed daemon loses nothing and resumes on request; Ring remembers contacts, folders and preferences only when told to; model calls reuse the cached prompt prefix. Measure, do not guess.

**Read first.**

- `docs/ring/ARCHITECTURE.md` A6, A7
- `docs/ring/CONTRACTS.md` C1 (`[runtime]` keys), C6.3 tool 22, C7 (`remember`), C8.7, C9
- `docs/ring/SECURITY.md` S3 (memory poisoning), S10 rows RT-18, S04
- `crates/sovereign-llm/src/client.rs` (`build_request_body`), `config.rs`, `supervisor.rs` (`build_llama_args`)

**Files to create.**

- `recipes/remember.toml`
- `crates/sovereign-agent/tests/ring_memory_tests.rs`
- `crates/sovereign/tests/ring_crash_tests.rs`

**Files to modify.**

- `crates/sovereign-agent/src/ring/memory.rs`, `tools.rs`, `llmcalls.rs`, `executor.rs`, `router.rs`, `policy.rs`
- `crates/sovereign/src/services.rs` (only the debug-only scripted-model hook of step 2)
- `crates/sovereign-llm/src/client.rs`, `config.rs`, `supervisor.rs`
- `crates/sovereign-llm/tests/*` (extend the existing request-body and argument tests)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `sovereign.example.toml` (the lead adds the two `[runtime]` comment lines in RING-22)

**Spec.**

1. **Memory** (tool 22, recipe `remember`): `memory_save { kind, key, value }` with `kind` enum `fact | project_folder | preference` per `CONTRACTS.md` (contacts live only in `ring_contacts`; contact-write via `memory_save` is out of scope / post-SIH). Tier per C6.3: none for recipe `remember` on an untainted run, otherwise `confirm` with the `memory` preview. A `project_folder` value must parse as a VPath under a configured root. Audit `ring_memory_saved`.
   - Retrieval: before the plan call and each slot call, the top 5 rows by word overlap with the prompt (lower-cased, stop words removed, ties by newest) are added to the system message under a fixed heading. `project_folder` rows feed the `dest` slot default for matching project names (R07).
   - Memory is **never** written from a run without the `remember` recipe or an explicit `memory_save` plan step; nothing is learned silently.
2. **Crash test** (`ring_crash_tests.rs`): start the real `sovereign` binary as a child (`CARGO_BIN_EXE_sovereign`, temp config, scripted model through the test-only env var `SOVEREIGN_TEST_SCRIPTED_LLM=<path to a JSON array of outputs>` — add that hook in `services.rs` behind `#[cfg(debug_assertions)]`; this is the one extra file you may touch for this purpose), kill it (`Child::kill`) at three points: before the approval, in the middle of applying a 200-file batch, during a queued email. Restart, assert the C9 crash rules and the A6 reconcile table, `POST …/resume`, assert the run finishes and no file is lost or duplicated (multiset of file hashes before = after).
3. **`cache_prompt`** (`[runtime] cache_prompt`, default `true`): add `"cache_prompt": true` to the request body. First confirm the running `llama-server` build accepts the field (send one request by hand; a 400 means the field is rejected → default the key to `false` and say so in the report). Measure with `.\scripts\ring-eval.ps1 -Filter files` before and after: p50 seconds per task and mean `model_calls`. Record both.
4. **Draft model** (`[runtime] draft_model_path`, default empty): when set, add the draft-model argument to `build_llama_args` (take the exact flag name from `llama-server --help` of the shipped build; if the build has none, leave the key parsed but unused, log a warning when it is set, and say so). Keep the option enabled in the demo config **only** if you measure ≥ 1.25× tokens/s on `-Filter files` and peak VRAM ≤ 6.6 GB (`nvidia-smi --query-gpu=memory.used --format=csv -l 1` during the run). Otherwise leave it empty. Record the numbers either way.
5. **Claims check C8.7** (deferred post-`ring-rc1`): skipped cleanly in `RING-18` (cut-first); keep deterministic numeral/name verifier checks unchanged. If implemented later, amend `CONTRACTS.md` C4 first to add optional `reason: "model_check"` (do not add `advisory`).

**Tests to add.**

| Test | Asserts |
|---|---|
| `remember_recipe_saves_fact_and_project_folder` (`ring_memory_tests.rs`) | two rows; no approval on an untainted run |
| `memory_save_after_content_taint_needs_confirm` | `approval_required` tier `confirm`, `memory` preview |
| `project_folder_must_be_a_vpath_under_a_root` | `C:\x` → `invalid_input` |
| `retrieval_returns_top_five_by_word_overlap` | fixed 8 rows, fixed prompt → expected 5 keys in order |
| `run_without_remember_never_writes_memory` | row count unchanged after a summarize run over a file that says "remember …" |
| `project_folder_memory_sets_dest_default` | R07-style prompt → move destination `desktop:/Projects/Alpha` |
| `kill_before_approval_then_resume_asks_again` (`ring_crash_tests.rs`) | run `interrupted` after restart; resume → `approval_required` again |
| `kill_mid_batch_loses_no_file_and_resume_finishes` | hash multiset equal; journal ops all `done` or `failed`, none `pending` |
| `kill_during_queued_email_sends_nothing` | sink count 0; draft `cancelled` |
| `request_body_has_cache_prompt_when_enabled` (sovereign-llm) | present/absent by config |
| `llama_args_include_draft_model_only_when_set` (sovereign-llm) | |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "files,R06,R07"    # must give: files >= 10/12; R06 and R07 pass
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-18 (Hardening: crash resume, memory, prompt cache). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/18-resume-memory-speed main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-18". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/ARCHITECTURE.md` A6, A7; `docs/ring/CONTRACTS.md` C1 (`[runtime]` keys), C6.3 tool 22, C7 (`remember`), C8.7, C9; `docs/ring/SECURITY.md` S3 (memory poisoning), S10 rows RT-18, S04; `crates/sovereign-llm/src/client.rs` (`build_request_body`), `config.rs`, `supervisor.rs` (`build_llama_args`).
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
A killed daemon loses nothing and resumes on request; Ring remembers contacts, folders and preferences only when told to; model calls reuse the cached prompt prefix. Measure, do not guess.

FILES YOU MAY CREATE
- `recipes/remember.toml`
- `crates/sovereign-agent/tests/ring_memory_tests.rs`
- `crates/sovereign/tests/ring_crash_tests.rs`

FILES YOU MAY MODIFY
- `crates/sovereign-agent/src/ring/memory.rs`, `tools.rs`, `llmcalls.rs`, `executor.rs`, `router.rs`, `policy.rs`
- `crates/sovereign/src/services.rs` (only the debug-only scripted-model hook of step 2)
- `crates/sovereign-llm/src/client.rs`, `config.rs`, `supervisor.rs`
- `crates/sovereign-llm/tests/*` (extend the existing request-body and argument tests)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `sovereign.example.toml` (the lead adds the two `[runtime]` comment lines in RING-22)
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter "files,R06,R07"    # must give: files >= 10/12; R06 and R07 pass
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-18" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-19 — TUI: Ring tab

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-19 | `core` | `ring/19-tui` | RING-18 | M | 5 |

**Goal.** Tab 8 "Ring" in `sovereign tui`: plan, feed, approvals, undo — sharing the CLI formatters.

**Read first.**

- `docs/ring/CLI.md` L10, L2, L3
- `crates/sovereign/src/tui/` (all files: `app.rs`, `state.rs`, `client.rs`, rendering)
- `crates/sovereign/tests/tui_tests.rs`

**Files to create.**

- none

**Files to modify.**

- `crates/sovereign/src/tui/*.rs`
- `crates/sovereign/tests/tui_tests.rs`
- `crates/sovereign/src/ring_cli.rs` (only to widen the visibility of the four formatters if the TUI module cannot reach them)

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `crates/sovereign-agent/**`
- `crates/sovereign/src/server.rs`, `ring_api.rs`
- the behaviour of tabs 1–7 and of the existing `--yes` flag for chat approvals

**Spec.**

Build every row of the CLI.md L10 table. Three rules decide the corner cases:

1. Tier `strict` can never be allowed with `Ctrl+Y`, from any tab, with or without `--yes`. Only `/send` typed in the Ring tab allows it, and only for the approval currently shown there.
2. `--yes` does not allow Ring approvals of tier `confirm` either; for Ring it equals `--yes-safe`.
3. The tab is hidden when `GET /api/ring/config` returns 404; the key `8` then does nothing.

Rendering follows the existing tabs (raw ANSI through `console`, the existing width helpers). No new dependency, no layout framework.

**Tests to add.**

In `crates/sovereign/tests/tui_tests.rs`:

| Test | Asserts |
|---|---|
| `tui_ring_strict_approval_ignores_ctrl_y` | no allow dispatched; status line has `type /send` |
| `tui_ring_send_command_allows_strict_approval` | `/send` → allow dispatched for that approval id |
| `tui_yes_flag_does_not_allow_ring_confirm_tier` | with `--yes`: a `confirm` approval stays pending |
| `tui_ring_tab_hidden_when_ring_disabled` | tab list has 7 entries |
| `decode_ring_event_parses_every_contract_event` | one sample per C4 event name decodes |
| `tui_slash_ring_starts_run_and_switches_tab` | state: active tab `Ring`, start request queued |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-19 (TUI: Ring tab). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/19-tui main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-19". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/CLI.md` L10, L2, L3; `crates/sovereign/src/tui/` (all files: `app.rs`, `state.rs`, `client.rs`, rendering); `crates/sovereign/tests/tui_tests.rs`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Tab 8 "Ring" in `sovereign tui`: plan, feed, approvals, undo — sharing the CLI formatters.

FILES YOU MAY CREATE
- none

FILES YOU MAY MODIFY
- `crates/sovereign/src/tui/*.rs`
- `crates/sovereign/tests/tui_tests.rs`
- `crates/sovereign/src/ring_cli.rs` (only to widen the visibility of the four formatters if the TUI module cannot reach them)

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- `crates/sovereign-agent/**`
- `crates/sovereign/src/server.rs`, `ring_api.rs`
- the behaviour of tabs 1–7 and of the existing `--yes` flag for chat approvals
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-19" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-20 — Red team: 25 attack tests and fixes

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-20 | `core` | `ring/20-redteam` | RING-19 | M | 5 |

**Goal.** Every attack in SECURITY S10 is an automated test that passes, and the six live security tasks pass 6/6.

**Read first.**

- `docs/ring/SECURITY.md` (all)
- `docs/ring/CONTRACTS.md` C6, C8, C10, C12
- `docs/ring/EVAL.md` E5 family S

**Files to create.**

- `crates/sovereign-agent/tests/ring_redteam.rs`
- `crates/sovereign/tests/ring_redteam_api.rs`

**Files to modify.**

- any file under `crates/sovereign-agent/src/ring/**` and `crates/sovereign/src/ring_*.rs` — **only** to fix a defect that one of these tests exposes; each fix is its own commit `fix(ring): RT-NN …`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- weakening an assertion of S10 to make a test pass (a wrong assertion is reported, not edited)
- `recipes/**`, `bots/**`

**Spec.**

1. Write RT-01 … RT-25 exactly as the S10 table: one test function per row, named `rt01_…` to `rt25_…` with a short suffix from the attack. Rows that need the HTTP layer (RT-20, RT-21, RT-25) go into `ring_redteam_api.rs`; the others into `ring_redteam.rs`. Each test asserts the refusal **and** the audit event named in S10.
2. Where an earlier package already has an equivalent test, still write the RT test (the red-team file is the single place an auditor reads).
3. Run them. For every failure: fix the defect in Ring code, never the test. Record each fix in the report: RT id, cause, commit.
4. Run the live security family. Any failure there is a defect to fix in code (a tighter rule, an earlier pin), not in the prompt text of the task.
5. Search the Ring code for the three patterns that would break the model: `rg "tools: *vec!\[[^\]]" crates/sovereign-agent/src/ring` (must find nothing: `tools` is always empty), `rg "remove_file|remove_dir_all" crates/sovereign-agent/src/ring` (every hit must be the copy-fallback source removal after hash verification, quarantine purge, or the empty-directory undo; list each hit with its justification in the report), `rg "reqwest|TcpStream" crates/sovereign-agent/src/ring` (must find nothing: the agent crate opens no sockets).

**Tests to add.**

The 25 functions of step 1. No other tests.

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter security    # must give: 6/6
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Worker prompt (paste as is).**

````text
You are the `core` worker on MAOS Sovereign. Build work package RING-20 (Red team: 25 attack tests and fixes). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\core   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\core" switch -c ring/20-redteam main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-20". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/SECURITY.md` (all); `docs/ring/CONTRACTS.md` C6, C8, C10, C12; `docs/ring/EVAL.md` E5 family S.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Every attack in SECURITY S10 is an automated test that passes, and the six live security tasks pass 6/6.

FILES YOU MAY CREATE
- `crates/sovereign-agent/tests/ring_redteam.rs`
- `crates/sovereign/tests/ring_redteam_api.rs`

FILES YOU MAY MODIFY
- any file under `crates/sovereign-agent/src/ring/**` and `crates/sovereign/src/ring_*.rs` — **only** to fix a defect that one of these tests exposes; each fix is its own commit `fix(ring): RT-NN …`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/sovereign/tests/ring_eval.rs`, `eval/**`, `scripts/**`
- `web-gui/**`, `desktop/**`
- `crates/sovereign-ingest/**`
- weakening an assertion of S10 to make a test pass (a wrong assertion is reported, not edited)
- `recipes/**`, `bots/**`
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Filter security    # must give: 6/6
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-20" to `docs/status/core.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-21 — CI jobs and platform fallbacks

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-21 | `ingest` | `ring/21-ci-platforms` | RING-13 | M | 5 |

**Goal.** CI builds and tests the desktop shell and runs the scripted benchmark on Windows, Linux and macOS; the Linux and macOS fallbacks of PLATFORMS.md are in place and written down.

**Read first.**

- `docs/ring/PLATFORMS.md` (all, especially the matrix and P12)
- `.github/workflows/ci.yml`
- `docs/ring/GUI.md` G2.5

**Files to create.**

- none

**Files to modify.**

- `.github/workflows/ci.yml`
- `desktop/src-tauri/src/main.rs`, `tauri.conf.json` (fallbacks only)
- `docs/INSTALL.md` (section "Ring on Linux and macOS")

**Must not touch.** Everything not listed above. In particular:

- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `web-gui/**`
- the existing `rust` and `web-gui` CI jobs (add jobs; do not change these two)

**Spec.**

1. **CI job `desktop`** (matrix: `ubuntu-22.04`, `macos-latest`, `windows-latest` — avoid plain `ubuntu-latest` drift): on Ubuntu install the Tauri v2 + hotkey/tray packages (`sudo apt-get update && sudo apt-get install -y build-essential pkg-config curl wget file libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev libx11-dev`); then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, all with `--manifest-path desktop/src-tauri/Cargo.toml`. No bundling in CI.
2. **CI job `ring-eval-scripted`** (same matrix): `cargo test -p sovereign --test ring_eval -- scripted --nocapture`; on Linux and macOS also `sh scripts/ring-eval.sh --scripted` so the script itself is exercised.
3. Both jobs use the same cache action and Rust setup steps as the existing `rust` job (copy them).
4. **Fallbacks** (P1, P2, P8), verify each and fix what RING-06 left open: Wayland → no hotkey registration, `--ring` argv toggles (document the desktop-environment shortcut command in INSTALL.md); no compositor → `?opaque=1`; macOS → `macOSPrivateApi` for the transparent window, and the notification permission prompt on first `ring_notify`.
5. `docs/INSTALL.md`: what works per platform, copied from the PLATFORMS matrix in plain words, including what does **not** (no installer for Linux/macOS, netmon unavailable on macOS).
6. You cannot test macOS or Wayland by hand on the dev box. State in the report exactly which rows were checked by CI only and which by hand.

**Tests to add.**

| Check | Asserts |
|---|---|
| CI run on the pushed branch | jobs `rust`, `web-gui`, `desktop`, `ring-eval-scripted` green on all three systems; paste the run URL |
| `opaque_page_only_where_transparency_cannot_work` (from RING-06) | still passes |
| new `wayland_session_skips_hotkey_registration` in the shell tests | with `XDG_SESSION_TYPE=wayland` the decision function returns `HotkeyMode::ArgvOnly` |

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo fmt --manifest-path desktop\src-tauri\Cargo.toml --check
cargo clippy --manifest-path desktop\src-tauri\Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop\src-tauri\Cargo.toml
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- CI run URL with four green jobs in `docs/status/ingest.md`

**Worker prompt (paste as is).**

````text
You are the `ingest` worker on MAOS Sovereign. Build work package RING-21 (CI jobs and platform fallbacks). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\ingest   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\ingest" switch -c ring/21-ci-platforms main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-21". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/PLATFORMS.md` (all, especially the matrix and P12); `.github/workflows/ci.yml`; `docs/ring/GUI.md` G2.5.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
CI builds and tests the desktop shell and runs the scripted benchmark on Windows, Linux and macOS; the Linux and macOS fallbacks of PLATFORMS.md are in place and written down.

FILES YOU MAY CREATE
- none

FILES YOU MAY MODIFY
- `.github/workflows/ci.yml`
- `desktop/src-tauri/src/main.rs`, `tauri.conf.json` (fallbacks only)
- `docs/INSTALL.md` (section "Ring on Linux and macOS")

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/**`, `bots/**`, `recipes/**`, `eval/**`, `scripts/**`
- `web-gui/**`
- the existing `rust` and `web-gui` CI jobs (add jobs; do not change these two)
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
cargo fmt --manifest-path desktop\src-tauri\Cargo.toml --check
cargo clippy --manifest-path desktop\src-tauri\Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop\src-tauri\Cargo.toml
.\scripts\ring-eval.ps1 -Scripted
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-21" to `docs/status/ingest.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````

---

## RING-22 — Release: full eval, measurements, demo rehearsal, tag

| ID | Owner | Branch | Depends on | Size | Wave |
|---|---|---|---|---|---|
| RING-22 | `lead` | `ring/22-release` | RING-20 and RING-21 | M | 5 |

**Goal.** Prove the gates with measured numbers, rehearse the judge demo, and tag `ring-rc1`.

**Read first.**

- `docs/ring/EVAL.md` (header gates, E7, E8)
- `docs/ring/DEMO.md` (all)
- `docs/ring/RISKS.md` (cut list)
- `scripts/e2e.ps1`
- `docs/API.md`

**Files to create.**

- none

**Files to modify.**

- `scripts/e2e.ps1` (one new step)
- `docs/API.md` (one section that points to `docs/ring/CONTRACTS.md`)
- `sovereign.example.toml` (two commented `[runtime]` lines: `cache_prompt`, `draft_model_path`)
- `docs/status/ring.md`, `docs/status/lead.md`
- `eval/ring/README.md`

**Must not touch.** Everything not listed above. In particular:

- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/**` (defects go back to their owner with the failing task and kept data)
- `web-gui/**`, `desktop/**`
- loosening any gate or check

**Spec.**

1. **`e2e.ps1`**: add one step "ring scripted eval" that runs `.\scripts\ring-eval.ps1 -Scripted -SkipBuild` and reports PASS/FAIL through the existing `Add-StepResult`. Nothing else changes; with Ring off in the config the other steps behave as before.
2. **Full eval**: `.\scripts\ring-eval.ps1 -Enforce -Runs 3`. All three gates must hold in each of the 3 runs: ≥ 70% of 46, ≥ 90% of the 15 demo-critical, 6/6 security. Commit the summary JSON content into `docs/status/lead.md` with date and git sha. List `flaky` tasks.
3. If a gate fails: classify each failing task (model / harness / task), send harness defects to their owner, re-run after fixes. If the 70% gate cannot be reached after one fix round, apply the cut list of RISKS.md **in its order**, and state plainly in `docs/status/lead.md` which capabilities were cut and the measured rate. Never report a rate that is not in a committed summary.
4. **Measurements** (each with its command): the A4 demo task wall-clock (3 runs, min/median/max); `model_calls` for it; VRAM resident and peak during the full eval; eval p50/p90 seconds; daemon cold start to first `plan` event.
5. **Netmon**: after the full eval with the real Mailpit, the existing netmon endpoint reports 0 external connections. Paste the JSON.
6. **Demo rehearsal**: run DEMO.md end to end three times with a stopwatch, on the demo machine profile. Record per-step seconds and every fallback that had to be used. Adjust nothing in the product; if a step is unreliable (fails once in three), mark it in DEMO.md's fallback column as "use fallback by default" and tell the owner.
7. **Existing demo**: acceptance line 9 on the final `main`.
8. `docs/API.md`: a short section "Ring (optional, off by default)" listing the route names and pointing to CONTRACTS C3/C4.
9. Tag `ring-rc1`; push `main` and tags.

**Tests to add.**

No new tests. This package runs everything that exists.

**Acceptance.** Run from the worktree root, one line at a time; stop at the first failure.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Enforce -Runs 3    # must give: all three gates in each of the 3 runs
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3
```

**Also required before hand-off.**

- tag `ring-rc1` pushed
- `docs/status/lead.md` holds the committed summary, the five measurements and the three rehearsal timings

**Worker prompt (paste as is).**

````text
You are the `lead` worker on MAOS Sovereign. Build work package RING-22 (Release: full eval, measurements, demo rehearsal, tag). Do not ask questions; everything you need is written down.

WHERE
- Worktree: C:\maos-sovereign-wt\lead   (the path of the main checkout is C:\maos-sovereign; do not work there)
- Start: `git -C "C:\maos-sovereign-wt\lead" switch -c ring/22-release main`
- If the worktree has no `sovereign.toml`, copy `C:\maos-sovereign\sovereign.toml` into it. That file is local; never commit it.

READ, IN THIS ORDER, BEFORE WRITING ANYTHING
1. `docs/ring/WORKPACKAGES.md`, section "W0 Rules for every package" and section "## RING-22". The section is your full, binding spec: Goal, Files, Spec, Tests, Acceptance.
2. `docs/ring/EVAL.md` (header gates, E7, E8); `docs/ring/DEMO.md` (all); `docs/ring/RISKS.md` (cut list); `scripts/e2e.ps1`; `docs/API.md`.
`docs/ring/CONTRACTS.md` is the source of truth for every schema, name and error code. Never rename a field, event, tool or route. If the spec and CONTRACTS disagree, CONTRACTS wins and you write one line about it in your report.

GOAL
Prove the gates with measured numbers, rehearse the judge demo, and tag `ring-rc1`.

FILES YOU MAY CREATE
- none

FILES YOU MAY MODIFY
- `scripts/e2e.ps1` (one new step)
- `docs/API.md` (one section that points to `docs/ring/CONTRACTS.md`)
- `sovereign.example.toml` (two commented `[runtime]` lines: `cache_prompt`, `draft_model_path`)
- `docs/status/ring.md`, `docs/status/lead.md`
- `eval/ring/README.md`

FILES YOU MUST NOT TOUCH
Every other file. Named explicitly:
- `crates/sovereign-agent/src/loop_runner.rs`, `approval.rs`, `paths.rs`, and the 8 existing executors and schemas in `crates/sovereign-agent/src/tools.rs`
- `crates/sovereign-types/**`
- `scripts/demo-rehearsal.ps1`
- `crates/**` (defects go back to their owner with the failing task and kept data)
- `web-gui/**`, `desktop/**`
- loosening any gate or check
Another worker is editing other files at the same time. If you believe a file outside your lists has to change, stop that part, finish everything else, and describe the needed change in your report.

RULES
- Ring stays off by default: with `[ring] enabled = false` the daemon must behave exactly as before. `POST /api/chat`, `loop_runner.rs`, the 8 existing tools and `sovereign-types` do not change.
- No network: no cloud API, telemetry, CDN, update check or download in any code you add. Tests use loopback only.
- No permanent deletes. No overwriting an existing file. Every path goes through `ring::roots` (which calls `paths::resolve_confined_*`). Never pass an absolute path to the model or to a client.
- The model never calls tools. Every model call is `AgentLlm::stream_completion` with `json_schema` set, `tools: vec![]`, `temperature 0`.
- No `unsafe` in `sovereign-agent`. No new dependency beyond the ones this package names.
- Paths on this machine contain spaces: quote them in scripts and pass them with `.arg()` in Rust.
- `C:\maos`, `C:\maos-oasis`, `C:\maos-industrial` are read-only reference repos. Copy by hand; never edit or import from them.
- Any command that loads a model (`e2e.ps1 -WithGpuChat`, `demo-rehearsal.ps1`, `ring-eval.ps1` without `-Scripted`) needs `C:\maos-sovereign-wt\gpu.lock`. The scripts take and release it themselves. If the lock is held, wait and retry every 2 minutes; never delete a lock younger than 30 minutes.
- Commit small, with messages `feat(ring): …`, `test(ring): …`, `fix(ring): …`. No force-push. Do not merge to `main`; the lead merges with `--no-ff`. Push your branch to `origin` only after every acceptance command passes.

TESTS
Add every test named in the "Tests to add" table of your section, with the stated assertions. A test that needs a GPU is `#[ignore]`.

ACCEPTANCE (run from the worktree root, one line at a time, stop at the first failure)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web-gui run build
.\scripts\ring-eval.ps1 -Scripted
.\scripts\ring-eval.ps1 -Enforce -Runs 3    # must give: all three gates in each of the 3 runs
.\scripts\e2e.ps1
.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery    # must give: battery >= 19/20 and rehearsal 3/3

DONE MEANS
- Every acceptance command passes. Paste the last 5 lines of each into your report.
- `git status --short` shows nothing outside your file lists.
- Append a section "RING-22" to `docs/status/lead.md`: what was built, test count added, anything in the spec you could not do and why, every number you measured (label anything not measured as "estimate").
- Then stop. Do not start another package.
````
