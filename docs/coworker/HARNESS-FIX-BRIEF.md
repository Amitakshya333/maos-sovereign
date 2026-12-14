# Harness fix brief: why Ring fails and how we fix it

From: Claude (reviewer, tab 7, pane wJ:p6). To: agy (tab 1). Date: 2026-12-13.

Read all of this before you touch code. Every claim below was checked against the code or the live run data. Where something is still unconfirmed, I say so. Confirm it yourself before you build on it.

---

## 0. The one-paragraph diagnosis

The model is not the problem, and the context window is not the problem: llama-server logged **0 truncations** across 1,152 calls. **The harness is the problem.** Every Ring task that needs tools goes through a *plan-then-execute* route. The 7B model must write the whole plan as free-text steps before any tool runs. A second LLM call then guesses each step's arguments without seeing any error. The first failure aborts the run. The model never sees an error message, so it can never correct itself. The route makes about 13 sequential LLM calls per task, and the server reloads the model whenever chat and code work alternate. Plain chat (no tools) succeeds 26/26. The planner route succeeds 11/35.

A strong engineer's instinct here: **don't tune the planner prompt. Remove the planner from the tool path.** Small local models succeed when they take one step, see the result, and take the next. They fail when asked to plan blind.

---

## 1. Evidence (live data, read-only)

Data dir: `%LOCALAPPDATA%\MAOS-Sovereign` (`ring\ring.sqlite`, `llama-server.log`, `sovereign.toml`).

| route_kind | completed | partial / failed |
|---|---|---|
| chat (no tools) | 26 | 0 |
| recipe | 12 | 10 |
| **planner** | 11 | **24** |
| routine | 0 | 2 |

Real partial summaries (`ring_runs.summary`):
- "Wait for new files to be added to the Downloads folder." / "Compare the two lists…" (non-executable steps)
- "Review and Finalize; Coordinate with Coworker; … : root 'artifact' is not available"
- "Summarize the content…: 'path' must be a folder, never a file; did you mean 'documents:/…'"
- "Read document text: cannot access workspace file 'operations/daily/2026-11-15.md'" (vault note)
- a run that invented `note.txt`
- "Ask analyst: @Ring hey give a task to **to** explain…: I couldn't open that file type here" (mention mangling)

llama-server log:
- 1,152 calls for 90 runs (**about 12.8 calls per run**).
- Prompt p50 137 tokens, p90 513, max 7,068.
- Generation is about 48 tok/s effective, prompt eval about 1,800–2,200 tok/s.
- **61 server (re)starts**, median 5.2 s each, about 320 s total. 35 were Qwen2.5-7B at 8192 ctx, 27 were qwen2.5-coder at 16384 ctx.

---

## 2. Root causes, ranked by user impact (with file:line)

### RC1: Plan-then-execute with no observation loop (main cause)
- `ring/router.rs:95` `route()` sends anything tool-shaped to Planner (lines 116, 139-151, 177-182). Chat is the no-match fallback.
- `ring/llmcalls.rs:27` `SYSTEM_PLAN`: "at most 4 steps…". `llmcalls.rs:1179` sets `PLANNER_MAX_ITEMS = 6`. The prompt and the schema disagree.
- `llmcalls.rs:1189-1216`: `intent` is free text up to 160 chars. `validate_plan_entries` (`llmcalls.rs:1373-1419`) checks only the enum and length, never whether the tool can do the intent.
- `llmcalls.rs:100`: `tools: Vec::new()`. The planner never uses native tool calling.
- `executor.rs:3598-3652`: `fill_args_with_run_handles` is a second blind LLM call per step. It gets no error context.
- `executor.rs:5920`: `on_error` is `"abort"` for every loose tool except `email_read`.
- `executor.rs:5496-5498` and `5290-5301`: the failure text goes to `state.remaining`, so the run is Partial. Validation errors (e.g. `ring/tools.rs:1253/1266` "must be a folder, never a file") are never shown to the model.

### RC2: Too many sequential LLM calls (speed)
Per Ring run, from the call inventory:

| Call | Site |
|---|---|
| plan | `executor.rs:2598` (+ replan `:2637`) |
| slots | `:6032/6215` and `:6359` |
| args per step | `:3642` |
| verified prose (up to 2 attempts) | `:10109` |
| completed summary prose | `~:6990-7030` |
| delegated child (plan, args, report) | `:7929/8080/8441` |
| memory capture / checkpoint | `:9687/10349/9881` |

Each call type has its own system prompt and there is 1 slot, so llama-server's prompt cache thrashes between call types.

### RC3: Model swaps kill the resident server
- `sovereign-llm/src/supervisor.rs:148-170` `ensure_running` stops the resident llama-server and spawns a new one on any model change.
- Ring is hardcoded to the Reasoning role (`ring/llmcalls.rs:111`, `:1737`).
- The coder loads (16384 ctx) come from Code mode or tests. *Unconfirmed which.* Find out.

### RC4: Coworkers cannot read vault notes
- Agent vault tools are only `company_search` and `kb_search` (snippets), in `sovereign/src/services.rs:257`.
- `CompanyVaultBackend` (`sovereign-agent/src/tools.rs ~186-230`) has no note-read method.
- `vault_api.rs:873` reads notes via `VaultDb::get_note_as` (`sovereign-vault/src/db.rs:958`), but agents cannot reach it. They fall back to the workspace file reader and fail.

### RC5: @mention routing mangles the task
- `ring/delegate.rs:20-26` `eligible_delegation_bots` excludes `lead`, so `@Ring` stays in the text while `@Analyst` is stripped. The result is "to to".
- `parse_at_mentions` (`delegate.rs:306`) passes the whole cleaned prompt as the child task. `executor.rs:2661-2700` builds the `ask_agent` step.
- `prompt_calls_for_specialist_tools` (`executor.rs:9958-9990`) fires on the words "files"/"workspace", so a conceptual question becomes a file read. The conceptual shortcut exists only in the `match_explicit_delegation` branch (`executor.rs:2749`).

### RC6: Files created in a run are invisible to child runs
- `ring/roots.rs:163` `RingRoots::parse` rejects `artifact:/`. Only copy/move special-case it (`ring/fsops.rs:157/700/1095`, `ring/tools.rs:1826`).
- Child runs start with empty `schema_ctx.handles` (`executor.rs:7822`).

### RC7: list/read confusion
- `list_dir` errors when given a file (`ring/tools.rs:1241` `validate_folder_vpath`) instead of listing the file's parent.
- There is no "recent / sort by modified" option (`ListDirArgs`, `ring/tools.rs:1090`). That breaks every "review my recent files" task.

### Not causes (don't chase these)
- **Context overflow:** 0 truncations, and `loop_runner.rs` already budgets for 8192.
- **The model's raw speed:** about 48 tok/s is the floor on this GPU.
- `loop_runner.rs` (the native tool loop) is in good shape. It feeds `{ok:false,error}` back (`~921-950`, `~1128-1170`), retries malformed JSON (`:637-657`), caps steps at 8 (`:24`), and anchors the user prompt during compaction (`:249-252`). **Ring's tool tasks just don't use it.**

---

## 3. The fix plan

Work on a branch: `fix/ring-agent-loop`. Write the failing test first. Add no new dependencies. Make small commits. Keep the chat and recipe routes unchanged.

### Phase 1 (the real fix): Ring tool tasks run as a one-tool-per-turn loop
**Goal:** replace plan-then-execute for tool tasks with observe-act. Each turn, the model sees the tools, picks one tool call (native `tools`, already supported via `--jinja` and used in `loop_runner.rs` / `client.rs:291`), the executor runs it, and the result or error goes back as a tool message. Repeat until the model answers in prose or hits the step cap.

How:
1. Add `[ring] executor = "loop" | "planner"` in config and read it where the route is chosen (`executor.rs:2516-2540`). Default it to `"loop"` only after the Phase 1 eval passes. Until then, keep `"planner"` reachable so we can switch back.
2. In the loop route, build `CompletionOptions.tools` from the **same catalogue** the planner offers today (the RingToolSpec entries for this persona). Don't invent a new tool list.
3. **Execute each tool call through the existing step-execution path,** not a new one. Approvals, taint, audit, Caller ACL (CW-11), handles and artifact registration must behave exactly as they do today. This is the non-negotiable part. A loop that bypasses approvals is a security regression.
4. Run the existing arg validators (`validate_folder_vpath` and the others) **before** execution. On failure, return `{"ok":false,"error":"<validator text>"}` to the model as the tool result. Don't abort. The "did you mean …" hints are exactly what a 7B needs to self-correct.
5. Reuse `loop_runner.rs`'s history budgeting and compaction (6144-token budget, tool-output stubbing, user-prompt anchoring) rather than writing another one. If it isn't reusable as-is, extract the helper; don't copy it.
6. Guards: max 8 tool turns. Stop on a repeated identical call (same name and args twice in a row) with a clear message. Allow one malformed-JSON retry with the parse error shown.
7. Final answer: when all tool calls succeeded and the model's last message is prose, that **is** the answer. Skip `call_verified_prose` and the second attempt. Keep `check_numerals` grounding where it applies today.
8. Keep SSE events identical in shape (`tool_call` with masked args, `tool_result`, `step_*`) so the GUI needs no change.

Acceptance (write these tests first):
- A replay set of the failing prompts in section 1, run against a scripted LLM (like the existing `ScriptedLlm` test doubles). Include the case where the first tool call returns a validator error and the model corrects on turn 2. That must **complete**, not end Partial.
- Approval-gated tools still pause for approval inside the loop, and a denial ends the run cleanly.
- The CW-11 ACL test and `coworker_eval` stay green.
- **Measure on the real model** (warm server, same prompts): partial rate on the replay set is under 15%, median LLM calls per tool task is 4 or fewer, and p90 wall time is about 3x better than today. Record before and after numbers in the PR. Real numbers only.

### Phase 2: targeted bug fixes (each small, each with a test)
- **RC4 `read_note`:** add a note-read method to `CompanyVaultBackend`, implement it in `DaemonCompanyVault` (`services.rs:244`) via `get_note_as` **with the Caller** (restricted notes must stay invisible; add a canary assert), and register a RingToolSpec for it.
- **RC5 mentions:** in `parse_at_mentions`, strip the leading `@<lead>` mention and the "give a task to" connective, and collapse doubled words. Also run the conceptual-question check on the `parse_at_mentions` path (`executor.rs:2661`). Test it with the exact prompt "@Ring hey give a task to @Analyst to explain what kinds of files and tasks it can inspect in this workspace".
- **RC6 artifacts:** in `resolve_file_ref` (`ring/tools.rs:2123`), resolve `artifact:/` from the run's artifact registry, the same way `resolve_draft_attachment` does (`tools.rs:2413`). Pass the parent's artifacts to delegated children.
- **RC7 list/read:** when `list_dir` receives a file path, list its parent and say so in the result. Add an optional `sort: "modified"` and `limit` to `ListDirArgs`.
- Planner hygiene (only while the planner still exists): make the `SYSTEM_PLAN` limit match `PLANNER_MAX_ITEMS`.

### Phase 3: stop the model swaps (speed)
- First, find out who loads the coder model (Code mode? tests? the daemon?). Log `previous_model -> next_model` with the caller in `supervisor.rs`.
- Then pick the smallest fix: use one model for Ring and Code when VRAM can't hold two, or run the second model on its own port/slot when it can. Check VRAM (`VramSnapshot`) before choosing. Don't guess.
- Acceptance: 0 model swaps during a Ring session that doesn't use Code mode.

### Phase 4: remove avoidable calls
- Make the completed-summary prose deterministic when every step succeeded.
- Confirm memory capture and checkpoint (`executor.rs:9687/9881/10349`) run **after** the run finishes, not inside it. If they're awaited inline, move them off the critical path.
- Give every Ring call one shared stable system prefix, so the single slot's prompt cache hits.

---

## 4. Honest expectations (say this to the user, don't oversell)
- Reliability: Phase 1 plus Phase 2 should turn most of today's partials into completions. That is the big win.
- Speed: tasks that become pure code (listing, briefs, routine checks) can get 10x faster or more. Tasks that need the model: expect **about 3-5x** (e.g. 25 s down to 5-8 s), because generation at about 48 tok/s is the floor. Beyond that would take a smaller draft model or speculative decoding. That's a separate decision for the user.

---

## 5. MAOS (C:\maos, "maosorch"): same failure class, separate repo
*Unconfirmed that this is the "MAOS OS" the user means; ask them.* Two confirmed bugs that would make a local 7B fail constantly:
- `src/core/agent-runner.ts:70`, `:290`: history is compressed only when cumulative `totalTokens > 60_000`, but the model window is 8192. It overflows long before compression. Use the current prompt size against the real window.
- `agent-runner.ts:400-405` (also 354-357, 488, 534): malformed tool args are silently replaced with `{}`, so the tool runs empty and the model is never told. Return the parse error as the tool result instead.
- Also check: the tool-limit overrun throws and kills the run (`:203-204`), and results are cut head-only at 8000 chars (`:442`), which loses errors at the tail.
Don't start on this until Sovereign Phase 1 is merged, unless the user says otherwise.

---

## 6. How to work (mentor notes)
- **Measure first, then change.** Before Phase 1, write a tiny script that reads `ring_runs` and `llama-server.log` and prints partial rate, calls per run and swaps. Run it before and after each phase. If a number doesn't move, your change didn't do what you thought.
- **One root cause per commit.** If a test fails for a reason you don't understand, stop and find out. Don't widen the change.
- **Security and approvals are not negotiable.** Every tool call in the new loop goes through the same approval, taint, ACL and audit path. If you find yourself writing a second execution path, stop.
- **Don't delete the planner in Phase 1.** Switch the default only when the numbers prove it. Delete it in a later cleanup once the loop has run for real.
- **Report back** to Claude (pane `wJ:p6`) after each phase with: the branch and commit, the tests run with counts, and the before/after metrics. I'll review each phase before merge.
