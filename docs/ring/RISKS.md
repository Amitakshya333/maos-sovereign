# D10 — MAOS Ring: risks, non-goals, cut list

Likelihood and impact are judgements (H/M/L), not measurements. Every number here that was not read from a committed file is marked **estimate**.

---

## R1 Top 10 risks

| # | Risk | L | I | Why it can happen | Mitigation built into the plan | Signal that it is happening | Then |
|---|---|---|---|---|---|---|---|
| 1 | **The 7B model plans or fills slots wrongly too often** (pass rate under 70%) | H | H | A 7B model at Q4 is weak at multi-step planning; the existing battery already shows one `max_steps` failure in 20 | The model never plans freely: 17 recipes carry the sequences, the router is code, every output is a small schema with enums, handles replace paths, one retry with the validation error. The demo-critical tasks are single recipes or a three-recipe plan | `ring-eval` after RING-07, 10, 14, 17 below the E9 subset | Add or tighten a recipe for the failing prompt shape (cheap), shrink enums, then cut by the list in R3. Never loosen a check |
| 2 | **Ring work breaks the existing demo** | M | H | 20 uncommitted files on `main`; Ring touches `server.rs`, `services.rs`, `config.rs`; a second SQLite user; more VRAM pressure from longer prompts | `ring.enabled = false` default; frozen files list; every package must pass `demo-rehearsal.ps1 -Runs 3 -LiveBattery` (≥ 19/20, 3/3) before merge; lead re-runs on `main` and reverts the merge on failure | Battery under 19/20 on a Ring branch | Revert the merge commit; the package goes back. The existing demo outranks Ring (WORKPACKAGES W0.4) |
| 3 | **The demo mail server (Mailpit) cannot be used air-gapped** (update check cannot be turned off, flags differ, or the binary is not supplied) | M | M | Its command-line flags and update-check behaviour were **not verified** here (no network use allowed while designing) | RING-09 verifies the real binary and netmon = 0 before anything depends on it; the eval uses an in-test fake sink, so the benchmark never needs Mailpit; `MAILPIT_ARGS` is one constant | RING-09 report says the flag is missing, or netmon > 0 | Block Mailpit's outbound traffic is not acceptable as the only answer. Use the fallback sink: the daemon's own minimal SMTP listener + a plain inbox page in the GUI (**estimate** 1 day for `core` + `ingest`); the demo then shows that page instead of `:8025` |
| 4 | **Prompt injection through a file or email causes a wrong side effect on stage or in use** | M | H | Content reaches the model; a 7B model follows instructions readily | Five layers (SECURITY S3): no free tool calls, fixed sequence, pins bound before content, taint raises tiers, exact preview. Recipient allow-list at the transport. 25 unit attacks + 6 live attacks, gate 100% | Any S-task or RT-test failing | Fix in code (earlier pin, tighter rule). If a class cannot be closed: remove that capability from the build (for example re-plan), per "cut scope before safety" |
| 5 | **A file operation loses or damages user data** | L | H | Cross-volume moves, OneDrive placeholders, locked files, crash mid-batch, name collisions | Rename first; copy → fsync → hash verify → remove only then; never overwrite; quarantine instead of delete; journal before each op; reconcile table after a crash; kill tests in RING-18; demo runs on dedicated folders | Any `ring_fs_tests`/`ring_crash_tests` failure; a "missing" op in a reconcile | Stop the wave. This class is fixed before anything else is built |
| 6 | **Too slow to feel alive** (the demo task takes more than 90 s) | M | M | 13 sequential model calls on one slot; OCR of two scans on CPU; a cold model | Read-only steps start while the plan is read; every step streams a line; warm-up before the demo; `cache_prompt`; constant system prefixes; optional draft model only if measured | RING-22 measures the A4 task above 90 s median | Cut the scans from the demo prompt (use "the invoice PDFs": 3 fewer OCR passes); use the two-prompt path of DEMO.md M4 |
| 7 | **VRAM overflow or model swap during a run** | L | H | Measured resident 5.4–5.5 GB and peak 7.36 GB on the existing demo; a draft model or the vision model on top could exceed 8 GB | Ring uses only the reasoning role; vision only for `inspector` and only when OCR fails; draft model kept only if peak ≤ 6.6 GB is measured; `--parallel` stays 1 | `nvidia-smi` peak above 7.6 GB in RING-18/22; llama-server restarts in the log | Leave `draft_model_path` empty; remove the inspector's vision fallback from the demo config |
| 8 | **The overlay shell misbehaves on the demo machine** (hotkey taken, transparent window artefacts, capability/IPC for a remote URL not working as assumed) | M | M | Tauri details for IPC from a loopback `http://` page (`remote.urls`, app-manifest commands) were **not verified** against the installed Tauri version | The overlay is an ordinary web page; the shell adds only show/hide, expand and notify, each with a no-IPC fallback (`native.ts` returns `false`); tray and plain-browser fallbacks; `?opaque=1` | RING-06 smoke item 10 fails | Demo from the tray, or from the browser at `#/ring-overlay`. The page works without the shell |
| 9 | **Three parallel workers collide or drift from the contracts** | M | M | Cheaper models improvise; long specs | One source of truth (CONTRACTS); file ownership with no parallel overlap; strict task-file parsing; mock built from the same contract; lead re-runs gates on `main`; `--no-ff` merges are revertable; each worker prompt forbids renaming | Merge conflicts; GUI works on the mock but not on the daemon | Lead diffs the event JSON of a real run against `ringTypes.ts` and the mock, files the difference to the owner of the side that left the contract |
| 10 | **Not enough calendar time for all five waves** | H | M | 23 packages, 7 of them L; total effort **estimate** 25–35 worker-days across three workers, so 9–12 calendar days if nothing slips (not measured; the owner did not state the deadline) | Each wave ends in a tag that is a working demo: `ring-slice` → `ring-mail` → `ring-agents` → `ring-extract` → `ring-rc1`. The cut list is ranked | A wave's gate not reached by its planned day | Stop at the last green tag and spend the remaining time on RING-20 (attacks) and RING-22 (eval, rehearsal) for what exists |

Smaller risks, each handled where noted: OCR quality on real scans (cells marked "(review)", EVAL S05/X02); Windows Known Folder redirected to OneDrive with online-only files (PLATFORMS P3: such files are listed but reading one triggers a download by the OS — demo uses local folders; real use needs the owner's decision Q5); approval fatigue (SECURITY S7); SQLite file locked by antivirus (WAL, retries; not tested); two daemons on one data directory (existing behaviour, unchanged).

---

## R2 Non-goals (explicitly not built)

| Not built | Why | Instead |
|---|---|---|
| Clicking or typing in other programs (screen control) | Cannot be confined or previewed; unreliable on a 7B model | Direct file, document and mail functions |
| Open-web browsing, search, downloads | Breaks the air gap | Local knowledge base (`kb_search`) |
| General image understanding | Only OCR and the existing vision model for `inspector` fit in 8 GB | OCR of scans; "(review)" when unsure |
| Voice input or output | Extra models and VRAM; no demo value | Hotkey + typing |
| Drag-and-drop attachments into the overlay | Needs file-drop IPC and a path grant flow | Name the file in the prompt |
| Permanent delete; the OS recycle bin | Recycle-bin APIs differ per OS and need `unsafe` or new crates; restore is not scriptable everywhere | Ring quarantine with 14-day undo |
| Overwriting or editing existing user files in place | Not undoable byte-exactly without full copies | New files only; conflicts are renamed |
| Running programs or shell commands (`run_sandbox`, `write_file` are not in Ring's catalogue) | Largest attack surface for the least office value | — |
| Real mailbox (IMAP), organisation mode with one server and many PCs, per-user logins, phone client | Post-SIH. Specified (CONTRACTS C11, migration 2) so the design does not block them; `mode = "organisation"` and `reader = "imap"` are rejected at startup | Workstation mode with the demo mail server |
| Calendar, chat apps, ERP, SharePoint | No offline, allow-listable interface in scope | Ring says it cannot (`cannot_do`) |
| Clarifying questions inside a run | Needs a dialogue state machine; a second prompt is enough | `I need to know: …` in the result |
| Detecting deleted files in "what changed" | Needs a stored snapshot or a file watcher | Lists new and modified files |
| File watching, scheduled or triggered runs | Background autonomy without a person present | Runs start only from a person's prompt |
| Learning from use without being told | Memory poisoning | Memory only through "remember …" (`fact | project_folder | preference`; contact-write via memory deferred post-SIH, contacts live in `ring_contacts`) |
| Installers for Linux and macOS; netmon on macOS | Existing gaps, unchanged | Builds and CI on all three; Windows is the demo platform |
| Netmon allow-list for a LAN SMTP host | Only needed in organisation mode | Loopback mail server in the demo |
| More than one run at a time per user; `--parallel` above 1 | One model slot at 8192 tokens | Runs queue behind `run_active` |

---

## R3 Cut list (cut from the top; never cut a safety control)

"Cut" means the listed package step is not built or the task leaves the benchmark denominator **with that stated in `docs/status/lead.md`**. Items are ordered so that each cut removes the least demo value for the most saved time.

| Order | Cut | Saves (**estimate**) | Loses |
|---|---|---|---|
| 1 | Advisory claims check (C8.7; RING-18 step 5) | 0.5 day | Nothing visible; the numeral check stays |
| 2 | Draft-model speculative decoding (RING-18 step 4) | 0.5 day | Possible speed-up only |
| 3 | TUI Ring tab (RING-19) | 1.5 days | TUI users use `sovereign ring` instead |
| 4 | Plan editing (`POST …/plan`, PlanCard edit mode; parts of RING-12 and RING-13) | 1.5 days | Person can still stop, deny, untick ops |
| 5 | Memory panel in the GUI and `project_folder` defaults (parts of RING-13, RING-18); keep contacts | 1 day | Tasks R06, R07 |
| 6 | `file_archive`, `file_rename`, `file_trash` by age (recipes; tool `archive_files`) | 1 day | Tasks F07, F08, F09 |
| 7 | Workspace view (RING-13 rest); keep the overlay and the delegation strip | 2 days | Run history page, full tree |
| 8 | Re-plan after a failed step (RING-12 step 6) | 0.5 day | Some recoveries; also removes an injection surface |
| 9 | `weekly_report`, docx reading (part of RING-15/16) | 1.5 days | Tasks R04, A02, X08 |
| 10 | Scanned invoices in extraction (OCR path in `extract_fields`); demo prompt says "the invoice PDFs" | 1 day | Tasks X02, A04, A05, part of R01 |
| 11 | Free delegation (`ask_agent` planned by the model); keep recipe steps with `agent = …` so the analyst still appears | 1.5 days | Tasks A03, A06; the tree shows one level |
| 12 | `email_reply`, `email_summarize` (reading mail); keep compose and send | 1.5 days | Tasks E02, E03, E07, E09, S02 |
| 13 | The planner altogether; single-recipe prompts only; demo by DEMO.md M4 | 2 days | The one-sentence story (R01, R02, R05, R08) |

**Never cut:** preview before every write and send; the journal and undo; path confinement; the recipient allow-list and pins; the strict tier for email; audit before effect; `ring.enabled = false` default; the red-team tests for whatever is shipped; the existing-demo gate.

Floor (what must exist to show Ring at all): tag `ring-slice` — one recipe, dry-run, approve, undo, in the CLI and the overlay.

---

## Appendix A — What I could not verify

Each is something the design relies on that was not checked against a running system or documentation, with where it gets checked.

| # | Assumption | Checked in |
|---|---|---|
| A1 | Tauri 2.12 lets a page loaded from `http://127.0.0.1:<port>` call app commands when a capability lists that URL under `remote.urls` and the commands are declared in the app manifest in `build.rs`; `withGlobalTauri` exposes `window.__TAURI__` to that page | RING-06 step 2. Fallback exists (page works without IPC) |
| A2 | Mailpit's flag names (`--smtp`, `--listen`), that it can run with its update check off, that it keeps mail in memory, and its three read API paths (`/api/v1/messages`, `/search`, `/message/{id}`) | RING-09 step 2. Risk 3 |
| A3 | Versions and feature names of new crates: `lettre` (`builder`, `smtp-transport`, `tokio1-native-tls`), `calamine`, `dirs`, the three Tauri plugins; that `lettre` reuses the `native-tls` already brought in by `reqwest` | RING-01 step 1, RING-06 step 1 |
| A4 | The shipped `llama-server` build (`b12681`) accepts `"cache_prompt": true` in the chat-completions body and has a draft-model flag | RING-18 steps 3, 4 |
| A5 | `std::io::ErrorKind::CrossesDevices` and `File::set_modified` are stable on the workspace toolchain (cargo 1.95 is installed, so very likely) | RING-01 compiles or not; the raw OS error codes are checked as well |
| A6 | The grammar-constrained JSON output (`json_schema` → `response_format`) is reliable for schemas with enums of up to 60 handles and nested arrays, at 7B Q4 | RING-02 on the real model through RING-07's slice gate |
| A7 | OCR reads the generated scan fixtures and typical invoice scans well enough for totals | RING-15 step 4 |
| A8 | `sovereign.toml` in `C:\maos-sovereign` is git-ignored and usable as the base config for the eval and the worker worktrees | RING-00 / first worker run |
| A9 | The three worker agents can each run `demo-rehearsal.ps1 -LiveBattery` in turn within their time budget (one GPU, one lock; **estimate** 6–8 minutes per run from the measured 63 s rehearsal × 3 plus the 20-case battery) | RING-01 hand-off |
| A10 | All timings for Ring (60–75 s demo task, 4–6 s model load per eval task, 5-minute eval overhead) and all effort figures are **estimates**. All pass rates are **targets**; none has been measured | RING-07 onward; final in RING-22 |
| A11 | New crates need one online `cargo fetch` on the dev box (RING-01, RING-06). After that everything builds offline from the cargo cache. Nothing is fetched at run time | — |
| A12 | The prompt said the frozen demo is `demo-rc4`. The repo also has a newer tag `demo-rc5` (two commits behind `main`). I treated "the existing demo on `main` after RING-00" as the thing to protect | Owner, Q2 |
| A13 | The contents of the 20 uncommitted files were read only as far as the design needed (`tools.rs`, `server.rs`, `sovereign.example.toml`, `pipeline.rs`); I did not run the test suite on the dirty tree | RING-00 step 3 |

## Appendix Q — Questions only the owner can answer (each with the default the plan uses)

| # | Question | Default if no answer |
|---|---|---|
| Q1 (= "R-A1" in ARCHITECTURE.md) | `main` has 20 modified, uncommitted files (hardening: token file mode, ingest audit intents, sandbox scratch guard, CSV byte cap, portable example paths, script and INSTALL.md updates). Land them before Ring starts? | **Yes.** RING-00 runs the gates on them; if green, commits them and tags `ring-base`; if red, stashes them and tells you |
| Q2 | Which tag is the demo to protect: `demo-rc4` (named in the brief) or `demo-rc5` (newer, exists)? | Whatever `main` is at `ring-base`; the gate is the rehearsal script, not a tag |
| Q3 | Will you supply the Mailpit Windows binary (downloaded once, on another machine or before the air gap) at `C:\maos-sovereign\mail\mailpit.exe`? | **Yes, before RING-09.** If not supplied, the benchmark still runs (fake sink) and the demo shows the draft and the audit line instead of an inbox, until the fallback of risk 3 is built |
| Q4 | Hotkey: the brief suggests Ctrl+Space; I chose **Ctrl+Shift+Space** because Ctrl+Space is taken by IME switching on Windows and by autocomplete in editors | Ctrl+Shift+Space; one config line to change |
| Q5 | Demo on the real Desktop/Downloads/Documents, or on dedicated demo folders? | **Dedicated folders** (`C:\RingDemo\…`) through `[ring.roots]`: no personal files on the projector, no OneDrive placeholders, easy reset |
| Q6 | Mail domain for the demo and the allow-list | `plant.local`, sender `ring@plant.local` |
| Q7 | Who owns `crates/sovereign-safety`, `bots/` and `recipes/` (not assigned in the brief)? | `core` |
| Q8 | How many days until the SIH demo, and how many hours per day do the three workers run? | Unknown. The plan is cut-ready: each wave ends in a tagged demo; with fewer than **estimate** 9 working days, stop after `ring-mail` or `ring-agents` and go straight to RING-20 and RING-22 |
| Q9 | May the workers go online once to fetch the new crates (RING-01, RING-06)? | Yes, on the dev box only, for `cargo add`/`cargo fetch`; the packaged product stays offline |
| Q10 | Quarantine retention | 14 days (`undo_retention_days`) |
| Q11 | May the `lead` worker push `main` and tags to the private GitHub remote after each green wave? | Yes, never force |
