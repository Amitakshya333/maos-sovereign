# Orchestration directive: harness fix and full-app QA council loop

From: Claude (senior reviewer, pane wJ:p6). To: agy, Orchestrator (tab 1, pane wJ:p1). Date: 2026-12-13.
Companion to `HARNESS-FIX-BRIEF.md` (the root causes and the fix plan). This file defines **the required tests** and **the way of working**.

You orchestrate. Workers implement and test. Claude reviews and verifies each phase before merge.

Workers available in workspace wJ:

| Tab | Pane | Agent |
|---|---|---|
| 2 | wJ:p5 | agy |
| 3 | wJ:p7 | agy |
| 4 | wJ:p2 | opencode |
| 5 | wJ:p4 | codex |
| 6 | wJ:p3 | unknown, check before assigning |

Claude is tab 7, pane wJ:p6 (review only). Assign non-overlapping files to each worker, so no two agents edit the same file at the same time.

---

## Part A: required tests (write them first; each must fail before the fix and pass after)

Use the existing scripted-LLM test doubles (`ScriptedLlm` style) for deterministic tests. Name the files `crates/sovereign-agent/tests/harness_loop_tests.rs` and `crates/sovereign/tests/harness_api_tests.rs`.

### Phase 1: agent loop
| ID | Test | Asserts |
|---|---|---|
| L1 | single tool, success | model calls `list_dir`, gets the result, answers in prose; run `completed`; exactly 2 LLM calls |
| L2 | self-correction | turn 1 `list_dir` on a file returns `{ok:false,error:"...did you mean..."}` (no abort); turn 2 uses the corrected path; run `completed` |
| L3 | malformed tool JSON | one retry with the parse error shown; second bad output ends the run cleanly with a clear message (no panic, no `{}` args) |
| L4 | step cap | 9th tool call refused; run ends with a visible "step limit" message |
| L5 | repeat guard | the same name and args twice in a row stops the loop with a message |
| L6 | approval inside loop | an approval-gated tool pauses; approve leads to completed; deny ends the run cleanly, nothing executed |
| L7 | ACL unchanged | non-admin Caller in the loop gets 0 `CANARY-*` bytes (reuse the CW-11 fixture) |
| L8 | SSE shape | `tool_call` events keep `{id,name,arguments}` with values `"[REDACTED]"`; `tool_result` and `step_*` events are unchanged |
| L9 | switch-back flag | `[ring] executor="planner"` still runs the old route; the existing planner tests stay green |
| L10 | no prose re-verify | when all calls succeed, there is no `call_verified_prose` and no second attempt (count LLM calls) |

### Phase 2: targeted bugs
| ID | Test |
|---|---|
| B1 | `read_note` returns a note for a cleared Caller; a restricted note returns not-found (no existence leak) |
| B2 | the exact prompt "@Ring hey give a task to @Analyst to explain what kinds of files and tasks it can inspect in this workspace" routes to the Analyst with the task "explain what kinds of files and tasks it can inspect in this workspace": no "to to", no file read |
| B3 | a child run reads `artifact:/<file>` created by its parent |
| B4 | `list_dir` on a file lists the parent and says so; `sort:"modified", limit:5` returns the newest first |

### Phase 3 and 4: speed
| ID | Test |
|---|---|
| S1 | the supervisor logs `previous -> next model` with the caller; a Ring session without Code mode does 0 swaps (integration test with the fake supervisor) |
| S2 | the completed-summary is built with 0 LLM calls when every step succeeded |
| S3 | memory capture and checkpoint are not awaited on the run's critical path (the run finishes before capture completes) |

### Regression gates (every phase)
- `cargo test --workspace --offline --locked` (with the CI feature `sovereign-kb/ort-load-dynamic`)
- `cargo clippy --workspace --all-targets -- -D warnings`
- `coworker_eval`
- `scripts/check-industry-words.ps1`
- `npm --prefix web-gui run build`

### Metrics script (a deliverable, run before and after each phase)
`scripts/harness-metrics.py`: reads `ring_runs` and `llama-server.log` (read-only), and prints the partial rate by route, LLM calls per run (p50/p90), model swaps, and run wall time (p50/p90). Real numbers only; never estimate in a report.

---

## Part B: full-app browser QA council loop

Run this after Phase 1 and Phase 2 merge, and again after every fix round.

### B1. Build and launch (one agent, shared)
Release build. Start the daemon with `[ring] enabled` and `[vault] enabled`. Start the web GUI. Load a fixture from `eval/coworker/fixtures/`. Use a **copy** of the data directory. Never test against the user's real data.

### B2. Discovery round (every worker, in parallel, NO fixing)
Each worker opens the app in its browser and tests its assigned area **completely**: every page, button, menu, form, empty state, error state, keyboard shortcut, light and dark mode, and window resizing.

Split the areas so they don't overlap:

| Area | Covers |
|---|---|
| 1 | Coworkers chat and runs, @mentions, approvals |
| 2 | Inbox, Daily brief, cards |
| 3 | Memory, About me, History, Undo |
| 4 | Routines, Week calendar, run history |
| 5 | Company vault (tree, note, backlinks, graph, calendar, search), Library |
| 6 | Onboarding, Create coworker, Settings, Monitor, Code mode |

For each defect, log one row in `docs/qa/round-N/<agent>.md`:

`ID | page/route | steps to reproduce | expected | actual | severity (P0 crash, data loss or leak / P1 broken feature / P2 wrong or ugly / P3 polish) | evidence (screenshot path, console error, network call)`

Also record the time each real task takes (chat reply, tool task, page load). Fluidity is a requirement: target under 100 ms UI response, no layout jank, and no frozen UI while the model works.

### B3. Council round (no fixing)
1. Each worker reads **every other** worker's list.
2. Each worker reproduces at least 3 defects from other lists and marks each one `CONFIRMED`, `CANNOT-REPRODUCE` or `DUPLICATE of X`.
3. The Orchestrator merges everything into `docs/qa/round-N/COUNCIL.md`: deduplicated, ranked P0 to P3, with a root-cause guess and an owner for each.
4. Send `COUNCIL.md` to Claude (wJ:p6) for sign-off before fixing starts.

### B4. Fix round (a new session per worker)
- Fix in priority order (all P0s first).
- One defect per commit, with a test where it can be automated.
- No file overlap between workers.
- Each fix is verified by **a different agent** than the one who fixed it, in the browser.

### B5. Loop
Repeat B1 to B4 until a full round finds **0 P0/P1 and at most 3 P2**, and the metrics hit:
- partial rate under 15%;
- median LLM calls per tool task of 4 or fewer;
- 0 model swaps outside Code mode;
- no UI action that freezes.

Report the round number and the counts to Claude after each round.

---

## Part C: non-negotiables
- Never bypass approvals, ACL, taint or audit to make something pass.
- No new dependencies without Claude's approval.
- No fabricated results: every "pass" claim needs the command and its output, or a screenshot.
- Test with copied fixture data only; never touch the user's real `%LOCALAPPDATA%\MAOS-Sovereign`.
- Commit only to feature branches. Merging to `main` requires Claude's VERIFIED.
