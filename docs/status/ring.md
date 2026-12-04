# MAOS Ring Status

| package | owner | branch | status | merge commit | date | eval summary |
|---|---|---|---|---|---|---|
| RING-00 | `lead` | `ring/00-baseline` | merged | `6c79feb` | 2026-12-03 | e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-01 | `core` | `ring/01-fs-core` | merged | `753d57b` | 2026-12-03 | ring_fs_tests 18/18 (235 total); e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-02 | `core` | `ring/02-harness` | merged | `3dafb8e` | 2026-12-03 | ring_harness_tests 21/21 (256 total); e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-03 | `core` | `ring/03-daemon-api` | merged | `cd7c3fc` | 2026-12-03 | ring_api_tests 13/13 (269 total); e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-04 | `core` | `ring/04-cli` | merged | `1258b39` | 2026-12-04 | ring_cli_tests 11/11 (281 total); ring --help ok; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-05 | `ingest` | `ring/05-overlay` | merged | `dc8dce4` | 2026-12-03 | selfCheckRingReducer + G9 smoke 1-9 PASS; web-gui build ok; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-06 | `ingest` | `ring/06-shell` | merged | `06b69c2` | 2026-12-04 | desktop 21/21; smoke-10 PASS vs real daemon; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-07 | `lead` | `ring/07-eval-slice` | merged | `7569a3f` | 2026-12-04 | scripted 5/5; live slice 5/5 (p50 14.48s, p90 15.48s); CLI dry-run 14.43s, run+approve 5.17s, undo ok; Overlay 15.47s, undo ok; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-08 | `core` | `ring/08-mail` | merged | `5203113` (`+c01e70a`) | 2026-12-04 | workspace 332 passed (7 ignored); ring_api_tests 15/15; ring_cli_tests 11/11; scripted 2.88s; ring recipes 10; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3; P5 ring-mail.secret + C12 mail_unavailable & 3 1-line exports documented |
| RING-09 | `ingest` | `ring/09-mail-pack-gui` | merged | `30d39b7` | 2026-12-04 | Mailpit binary missing -> fallback: pack -MailpitBin (temp placeholder pack-diff ok), INSTALL.md §8, email_summarize mock ok; workspace 332 passed (7 ignored); npm build 61 modules; scripted 3.67s; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-10 | `lead` | `ring/10-eval-mail` | merged | `9ffe192` | 2026-12-04 | workspace 336 passed (7 ignored); npm build 61 modules; scripted ok; live email 7/9 (E01-E03 3/3, p50 15.02s, p90 20.20s; E04 expected fail until RING-12; E07 miss fixed in `ring/10b-email-latest` `e9b0664` -> live email 8/9); Mailpit-bin skipped (missing); e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3; tagged `ring-mail`; `docs/reconcile-ring11-14` reconciled C4/C6.3 optional fields & E4 `docx_contains`; RING-13 Spec 3 no-reorder + `useRingRun.ts` 4-line exception approved & logged |
| RING-11 | `core` | `ring/11-delegation` | merged | `c0dfe02` | 2026-12-04 | workspace 350 passed (7 ignored, incl. `ring_delegate_tests` 12/12 + `bots_toml_ring_tools` + 10b `ring_mail_tests`); npm build 61 modules; scripted ok; live email 8/9 (E07 pass 10.93s, p50 12.95s); live `ring --dry-run` delegation ok (`planner ask_agent`, `analyst`, 14s); e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 (248.36s, 60.42s, 60.18s); security/budget hardening + 1-line `crates/sovereign/src/lib.rs` export & optional C4/C6.3 fields documented |
| RING-12 | `core` | `ring/12-planner` | merged | `7fa4b43`+`e537a34` | 2026-12-04 | workspace 370 passed (7 ignored, incl. `ring_planner_tests` 19/19, `ring_mail_tests` 25/25, `ring_api_tests` 16/16); npm build ok; scripted ok; e2e 15/15 (1 skip); live `files,email` 14/14 (`E04` 15.89s, `p50` 11.37s); demo-rehearsal battery 19/20, rehearsal 3/3 (234.4s, 58.7s, 61.11s); exceptions/rulings: `email_draft` enum-constrained `attachments` & `fix/ring-12-security` (omit `inst.intent` in Phase-1 pins, `ensure_pins_within_baseline` + `extra_pins` + runtime recipient pins preserved, removed `reorder_steps` per C3, `plan_version` CAS + locked checkpoints, `MailSummaryRecord::backend_id` serde default) |
| RING-13 | `ingest` | `ring/13-workspace-gui` | todo | — | — | — |
| RING-14 | `lead` | `ring/14-eval-agents` | todo | — | — | — |
| RING-15 | `ingest` | `ring/15-doc-extract` | merged | `e6095d4` | 2026-12-04 | extract_tests 8+1 (scan_fixtures ok); scripted 5/5; e2e 15/15 (1 skip); demo-rehearsal battery 19/20, rehearsal 3/3 |
| RING-16 | `core` | `ring/16-extraction` | todo | — | — | — |
| RING-17 | `lead` | `ring/17-eval-extract` | todo | — | — | — |
| RING-18 | `core` | `ring/18-resume-memory-speed` | todo | — | — | — |
| RING-19 | `core` | `ring/19-tui` | todo | — | — | — |
| RING-20 | `core` | `ring/20-redteam` | todo | — | — | — |
| RING-21 | `ingest` | `ring/21-ci-platforms` | todo | — | — | — |
| RING-22 | `lead` | `ring/22-release` | todo | — | — | — |

## Architect Rulings & Approved Exceptions Log

- **RING-12 (`fix/ring-12-security`)**: `inst.intent` excluded from Phase-1 pins; `edit_plan` `set_slots` enforces `ensure_pins_within_baseline` while preserving prompt `extra_pins` and runtime `email_reply` recipient pins; `reorder_steps` removed per C3; optimistic `plan_version` CAS + `sync_to_live_plan` merge + locked SQLite checkpoints (`MailSummaryRecord::backend_id` `serde(default)`).
- **RING-14 (`eval-agents`)**: approved adding `zip = "2.2"` under `[dev-dependencies]` only in `crates/sovereign/Cargo.toml` (0 new `Cargo.lock` `[[package]]` entries; verify offline); `docx_contains` unzips `word/document.xml`, strips XML tags, decodes basic XML entities, and collapses whitespace per `WORKPACKAGES.md`.
- **RING-18 (`resume-memory-speed`)**: `memory_save` keeps 3 contracted kinds (`fact | project_folder | preference`, contacts remain in `ring_contacts`); advisory C8.7 (`claims`) deferred post-`ring-rc1` (`docs(ring)` `39050d0`).
