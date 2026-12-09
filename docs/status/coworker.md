# MAOS Coworker Build Status

Tracked by Orchestrator (`lead`) per `docs/coworker/PLAN.md` P7.

## Wave 0 — Baseline (`CW-00`)
- **Branch:** `cw-00-baseline` (from `main` `bcc8510`)
- **Worktrees created:** `lead`, `core`, `ui`, `platform` under `C:\maos-sovereign-wt\`
- **Dependencies:** `crates/sovereign-vault` (`rusqlite`, `sovereign-safety`, optional `rumqttc` behind `mqtt`), `web-gui/package.json` (`d3-force`)
- **Contracts:** `docs/coworker/CONTRACTS.md` (CONTRACTS APPROVED with amendments A1–A11); `docs/coworker/DESIGN.md` (`cfe3fee`, binding for CW-03b/CW-06/CW-12)
- **Fixtures:** `eval/coworker/fixtures/{manufacturing,cold_chain,retail}/` (30 days each, 4 seeded anomalies each, `CANARY-A7` / `B7` / `C7`)
- **Gate script:** `scripts/check-industry-words.ps1`

## Package Queue
| ID | Owner | Wave | Depends | Status | Commit |
|---|---|---|---|---|---|
| CW-00 | lead | 0 | — | merged | fb19d5e |
| CW-01 | core | 1 | CW-00 | merged | 0a9e739 (c5e4544) |
| CW-02 | core | 1 | CW-01 | merged (`cw-02-events-personas`) | 8db6158 (bab2635) |
| CW-03 | ui | 1/2 | CW-00, CW-02 | mocks merged (live events on main `8db6158`) | 9291c12 (ab65e6c) |
| CW-03b | ui | 1/2 | CW-03 | merged (`cw-03b-visual-system`, G1-G4 `3494f65`) | 72e7741 (3494f65) |
| CW-04 | platform | 1 | CW-00 | merged (`cw-04-identity-acl` `4f5e96c`, temp admin gate on `/api/chat` + `/api/ring/*` until CW-11; `/api/approvals` gated in CW-07) | 4f5e96c |
| CW-05 | core | 2 | CW-02 | merged (`cw-05-memory-checkpoint-docs` `0e9f339` incl. 1-line `coworker_router` mount) | af091dd (0e9f339) |
| CW-06 | ui | 3 | CW-03b, CW-05 | merged (`cw-06-inbox-memory-cards`, `H1-H3` `e798a94`; live API merged in CW-05 `af091dd`) | c1fd75c (e798a94) |
| CW-07 | platform | 2 | CW-04 | merged (`cw-07-connectors-raw-profiler` `4452872` + `/api/approvals` gate) | 3a15fd4 (4452872) |
| CW-08 | core | 3 | CW-05 | merged (`cw-08-routines-engine` `64cee0d`) | 3797385 (64cee0d) |
| CW-09 | platform | 3 | CW-07 | merged (`cw-09-discovery-baselines` `e284f86`) | b4b54cf (e284f86) |
| CW-10 | platform | 4 | CW-09 | merged (`cw-10-digest-kb-vault-viewer` `74610f8`) | f7110a8 (74610f8) |
| CW-11 | core | 4 | CW-08, CW-10 | in_progress (`cw-11-company-tools-group-acl`, tab 2 wH:p5) | — |
| CW-12 | ui | 4 | CW-06, CW-09, CW-10 | live wiring pass (`cw-12-live-wiring` against real `CW-05..10` endpoints, tab 3 wH:pA) | caf1d4c (9f1df6b) |
| CW-13 | lead | 5 | CW-11, CW-12 | pending | — |

## Ownership Exceptions & Rulings (Claude)
- **`CW-02` (`crates/sovereign/src/bots.rs`):** Core granted edit rights for `CW-02` only to add additive `#[serde(default)]` coworker fields (`persona`, `greeting`, `memory_cap_chars`, `avatar_color`, `avatar_glyph`).
- **`CW-02` (`crates/sovereign/src/services.rs`, `BotPublic` ~lines 230–246):** Core granted edit rights for `CW-02` only for the `BotPublic` block. Platform (`cw-04-identity-acl`) does not touch it today; if `CW-04` merges after `CW-02` and conflicts there, Platform rebases onto `main`.
- **`CW-05` (`crates/sovereign/src/server.rs`):** Core added `pub fn coworker_router(state: AppState) -> Router<AppState>` in `crates/sovereign/src/ring_api.rs` (top-level `/api/memory*`, `/api/threads/{id}/files`, `/api/threads/{id}/close`) and was granted a 1-line Ownership Exception on `server.rs` (`build_router::api_protected`) to add `.merge(crate::ring_api::coworker_router(state.clone()))` verified by `0e9f339` / `af091dd`.
- **`CW-04` (`crates/sovereign/src/main.rs`):** Platform granted edit rights for `CW-04` only for the 5 `sovereign user add` parts (`User` variant, `UserAction::Add`, dispatch arm, `cmd_user_add`, one help line; hash only in storage, never log raw token).
- **`CW-04` -> `CW-11` Security Gate & `Caller` Threading:** Platform added a temporary admin-only gate on `/api/chat`, `/api/ring/*`, and `/api/approvals` (403 for non-admin `ring_users` tokens) in `CW-04`/`CW-07`. Core is granted an Ownership Exception in `CW-11` on `crates/sovereign/src/server.rs` + `services.rs` + `crates/sovereign-agent` ONLY to wire `VaultDb`/`Caller` into `ToolDependencies`/`RingRuntime`, thread `Caller` fail-closed into `kb_search` (`crates/sovereign-agent/src/tools.rs`) and all company tools/agent runs (enforcing per-caller approval/thread checks), and remove the temporary admin gate after passing the non-admin `0 bytes` red-team suite.
