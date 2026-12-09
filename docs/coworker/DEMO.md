# MAOS Coworker — 6.5-Minute Offline Demo Script

One workstation, zero cloud calls, network cable unplugged. The viewer watches a company workspace go from raw folders to confirmed coworkers, deterministic daily briefs, scheduled routines, a linked Company Vault with strict scope isolation, and reversible actions — with `0` external network connections.

> Note: Cumulative times below (`0:00`–`6:30`) are structured targets for a rehearsed offline run on local hardware. Interactive LLM turns depend on local model throughput; fallback paths keep deterministic inspection, daily briefs, routines, and vault navigation responsive if an LLM turn runs slow.

---

## 1. Key Takeaways

1. **Deterministic discovery before automation.** Onboarding profiles folders statistically (`POST /api/discovery/profile` + `POST /api/discovery/draft`) and puts proposed entities, metrics, coworkers, and routines in front of the owner — nothing goes live until confirmed (`POST /api/discovery/confirm`).
2. **Zero-LLM daily brief.** Opening Inbox loads `GET /api/inbox/brief` (`llm_used: false`) directly from computed baselines and vault state with `0` LLM calls.
3. **Human-in-the-loop side effects.** Outbound email and mutating tool calls stop on explicit approval cards (`Keep draft` / `Edit` / `Send` on outbound email; never `Always`), with masked `tool_call` arguments (`"[REDACTED]"`) on the event stream and atomic Undo journals on Memory edits/clears.
4. **Enforced scope isolation.** Restricted files and `confidential` notes are filtered out of Vault tree, search, backlink counts, graph edges, and `kb_search_as` agent results for unauthorized callers.
5. **Measured local privacy.** `GET /api/netmon` (`#/monitor`) records `0` external connections across the entire walkthrough.

---

## 2. Pre-Flight Setup (Before Starting the Clock)

| Item | Prepared State |
|---|---|
| Network | Wi-Fi off, Ethernet cable unplugged. Verify in OS settings and open `#/monitor` (`Network Monitor`) in a pinned tab or panel. |
| Daemon & UI | MAOS daemon running with `[ring] enabled = true`; web UI open (`#/ring` or desktop app); local LLM server warm (`POST /api/chat` warmup complete if using live GPU generation). |
| Demo data | Copy one fixture dataset (e.g., `eval/coworker/fixtures/manufacturing`, `cold_chain`, or `retail`) into a clean demo directory (e.g., `C:\CoworkerDemo\Data`), keeping at least one restricted document separated by clearance/scope (`restricted_*.md`) to verify ACL isolation. |
| Auth | Signed in via daemon session token (admin session for setup/onboarding; optionally a separate non-admin `ring_users` token ready to verify restricted-scope filtering). |
| Vault baseline | Either start fresh for Act 1 (`#/onboarding`) or pre-run `POST /api/vault/digest/run` if showcasing populated nightly notes immediately in Act 3. |

---

## 3. Timed Walkthrough (`0:00` – `6:30`)

| Step | Time | Route / Action | What Appears on Screen | Presenter Line & Key Check | Fallback |
|---|---|---|---|---|---|
| **1. Connect & Draft** | `0:00` | Open `#/onboarding` (**Set up your workspace data**). Add `C:\CoworkerDemo\Data` (`Add source`) and press **Inspect & draft model ›**. | Step 1 lists connected sources (`POST /api/vault/sources`). Step 2 opens with detected entities, metrics, proposed coworkers (checked), and routines (checked), editable inline. | "Before any coworker runs, MAOS scans the folder and drafts what it sees. Nothing is active yet — I edit or uncheck anything before approving." | Folder path mistyped: select an existing source or check `GET /api/vault/sources` permissions. |
| **2. Confirm Workspace** | `0:50` | Toggle/edit one proposed item, then press **Confirm & activate**. Click **Open Coworkers**. | Step 3 confirms **Workspace active** (`POST /api/discovery/confirm`). App switches to **Coworkers** (`#/ring`, `Alt+1`). | "One confirmation activates the workspace model, coworkers, and baseline watchers." | Skip editing inline fields and click **Confirm & activate** directly if short on time. |
| **3. Daily Brief (`0` LLM)** | `1:20` | Press `Alt+3` or click **Inbox** (`#/inbox`). Inspect the **Daily brief** card; edit one line inline. | **Daily brief** renders deterministic baseline highlights (`GET /api/inbox/brief`, `llm_used: false`) alongside the Inbox handoff composer ("Hand it off. Come back to an answer."). | "Opening Inbox does not wake a model — the Daily brief is assembled deterministically from numbers and journals (`0` LLM calls)." | Click **Ask about this ›** to pre-fill the Coworkers composer if ready to jump straight to a task. |
| **4. Handoff & Approval** | `2:00` | In the Inbox composer (or **Coworkers** `#/ring`), assign a coworker with `@coworker` (e.g., summarize recent anomalies and draft an update) and inspect **Needs you** / inline card. | Run streams plan and tool status without leaking sensitive scalar args in SSE (`arguments` masked as `"[REDACTED]"`). Outbound email approval card displays strictly **Keep draft**, **Edit**, **Send** (never **Always**). | "Side effects pause cleanly until I approve. An outbound email never offers an 'Always' shortcut, and cards never block typing in another thread." | Local GPU slow: show an active **Needs you** approval row and Memory/Undo in Step 5 while the turn finishes. |
| **5. Memory & Undo** | `3:00` | Open `#/memory` (or coworker right-panel **Settings** → **Knows** → saved memories link). Edit or remove an item, then click **Undo** (or open **History**). | Two groups (**Always used**, **Used when relevant**), **About me** budget meter, one-line Undo toast, and History drawer (`GET /api/memory/journal`, `POST /api/memory/undo/{journal_id}`). | "Every coworker memory is inspectable, capped cleanly, and reversible from a journal." | If memory list is empty, add a one-line preference first so Edit/Remove + Undo stays live. |
| **6. Routines & Calendar** | `3:45` | Press `Alt+2` or open **Routines** (`#/routines`). Toggle **Week** calendar view, inspect A7 policies (`missed_policy`, `overlap_policy`, `run_location`), and trigger **Run now**. | Sentence cards + 7-day Week calendar (`POST /api/routines/{id}/run`) and run outcome history (`GET /api/routines/{id}/runs`). | "Recurring work sits on a deterministic calendar with explicit catch-up and overlap rules." | Click any calendar day slot to show interactive schedule creation without waiting for the run to finish. |
| **7. Company Vault & Graph** | `4:30` | Press `Alt+6` or open **Company vault** (`#/vault`). Select a daily note, click a `[[wikilink]]`, inspect **Backlinks**, then switch to **Graph** and **Calendar**. | Scope-filtered file tree (`GET /api/vault/tree`), Markdown reader with clickable `[[wikilinks]]`, Backlinks pane (`GET /api/vault/backlinks`), interactive `d3-force` graph (`GET /api/vault/graph`), and Daily notes calendar (`GET /api/vault/calendar`). | "Every run, fact, and note links into a local Obsidian-style graph — no cloud sync." | If digest has not run yet, run `POST /api/vault/digest/run` once or use KB Search (`GET /api/vault/search`) in the Vault pane. |
| **8. Scope Isolation Check** | `5:20` | Search for the restricted document keyword (or ask a coworker as a scoped non-admin `ring_users` caller). | Tree, `GET /api/vault/search`, backlink counts, graph nodes, and coworker searches all return zero restricted titles or snippets. | "Restricted files stay invisible to non-authorized coworkers and users — never surfaced in search, backlinks, or graph edges." | Demonstrate via `curl` against `GET /api/vault/search` with a non-admin token if running single-session UI. |
| **9. Zero External Egress** | `5:55` | Open **Network Monitor** (`#/monitor`) or inspect `GET /api/netmon`. | Network Monitor shows `0` outbound external connections across onboarding, inbox brief, coworker turns, routines, and vault browsing. | "Zero bytes left this machine. Unplugged and measured." | Inspect OS NIC status alongside `GET /api/netmon` to show no external sockets. |

---

## 4. Resetting Between Runs

1. Undo any temporary Memory changes via the History drawer (`POST /api/memory/undo/{journal_id}`), or clear per-coworker memories from **Settings → Danger**.
2. Remove temporary sources via `#/onboarding` (`DELETE /api/vault/sources/{id}`) if re-running Act 1 from scratch.
3. Confirm no stale pending approvals remain in `#/inbox` (**Needs you**) before starting the next walkthrough.
