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
| CW-01 | core | 1 | CW-00 | in_review (`cw-01-screenshot-bugs`, tab 2 wH:p5) | c5e4544 |
| CW-02 | core | 1 | CW-01 | pending | — |
| CW-03 | ui | 1/2 | CW-00, CW-02 | mocks merged (live pending CW-02) | 9291c12 (ab65e6c) |
| CW-03b | ui | 1/2 | CW-03 | in_progress (tab 3 wH:pA, DESIGN.md visual pass) | — |
| CW-04 | platform | 1 | CW-00 | in_progress (tab 4 wH:pE Muse Code) | — |
| CW-05 | core | 2 | CW-02 | pending | — |
| CW-06 | ui | 3 | CW-03b, CW-05 | pending | — |
| CW-07 | platform | 2 | CW-04 | pending | — |
| CW-08 | core | 3 | CW-05 | pending | — |
| CW-09 | platform | 3 | CW-07 | pending | — |
| CW-10 | platform | 4 | CW-09 | pending | — |
| CW-11 | core | 4 | CW-08, CW-10 | pending | — |
| CW-12 | ui | 4 | CW-06, CW-09, CW-10 | pending | — |
| CW-13 | lead | 5 | CW-11, CW-12 | pending | — |
