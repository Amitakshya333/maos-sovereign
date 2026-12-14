# Web Council Round 2 — Consolidated Defect Triage & Fix Plan

- **Live Target:** `http://127.0.0.1:17342` (release `sovereign.exe`, isolated QA directory `%TEMP%\maos-qa-r2-20261214171501`, `%LOCALAPPDATA%\MAOS-Sovereign` untouched)
- **Discovery Reports:** [p2.md](p2.md) (Seat 1), [p4.md](p4.md) (Seat 2), [p5.md](p5.md) (Seat 3), [p7.md](p7.md) (Seat 4)
- **Cross-Reproduction Reports:** [repro-p2.md](repro-p2.md), [repro-p5.md](repro-p5.md), [repro-p7.md](repro-p7.md)
- **Round 1 Regression Gates Confirmed Green:** Topbar `390x844` wrapping (`docOverflowX: 0`), `#/inbox` Waiting `Dismiss`, `#/routines` Week `760x720`/`390x844` + slot creation + run history, `#/settings` Island & Notch controls, `#/notch` `180x32` centered `0px` offset (Dark & Light) + expanded panel, Jump-to-latest centered `10px` above composer (`4–16ms` click-to-paint), `#/models` zero vision duplicates, Code Mode Picker / Protected-Root Refusal / CodeMirror 6 IDE Editor (`Ctrl+S`, `Ctrl+F`, `409` reload) / Line-Mode Terminal (`echo hi`, `cargo check`, history, `Send output to chat`, `Stop`), plus live `gemma4:e2b` Bug a (`artifacts/chain_check.docx` + `@Doc Writer`, 12.0s), Bug c (no-browser refusal, `tool_calls: 0`), and Bug d (`"weekly brief"` planning framework, 6.0s).

## Consolidated Ranking (`P0 -> P1 -> P2 -> P3`)

| Severity Counts | Count | Notes |
| --- | ---: | --- |
| **P0 (Crash / Leak / Security)** | **0** | Zero console errors, zero crashes, `.git`/`..`/protected roots/unauth all properly denied (`401`/`403`) |
| **P1 (Broken Feature)** | **2** | Must fix in Fix Round (`R2-P7-01`, `R2-P7-02`) |
| **P2 (Wrong / UI / Air-Gap Copy)** | **8** | All 8 fixable cleanly in non-overlapping file buckets before re-verification |
| **P3 (Polish)** | **7** | `R2-S3-02/03/04/07/08/09`, `R2-P7-09` (`R2-S3-08` checkbox gap trivial 1-line CSS bonus) |
| **Dismissed (`CANNOT-REPRODUCE`)** | **1** | `R2-S3-05` dismissed (`repro-p7.md` proved `paddingBottom: 96px` clears ActivityBar) |

### Prioritized Defect Table & File Ownership

| ID | Sev | Route | Summary | Cross-Repro | Suspected Root Cause | Fix Bucket / Owner |
| --- | --- | --- | --- | --- | --- | --- |
| `R2-P7-01` | **P1** | `#/vault` | Inline `.cw-wikilink` `M-101` (`[[entities/M-101]]`) inside `operations/daily/2026-11-15.md` omits `operations/` scope prefix -> `GET /api/vault/note?path=entities%2FM-101.md` `404` | CONFIRMED (`p2`, `p5`, `p7`) | `CompanyVaultView.tsx:912` calls `openNote(targetPath)` verbatim without prepending active note scope (`operations/`) | **Bucket A (`wJ:p2`)**: `CompanyVaultView.tsx` |
| `R2-P7-02` | **P1** | `#/ring` (`gemma4:e2b`) | `"Read downloads:/weekly_sales.csv and give me a 2-bullet revenue summary by region."` echoed raw `Matched (1): ...` search output without 2-bullet synthesis | Live (`p7`) | `executor.rs` / Ring loop exited after `search_files` step or returned `summarize_run_output` fallback (`Matched (...)`) without completing synthesis step when user requested reading & summarizing | **Bucket B (`wJ:p1` / `wJ:p4`)**: `crates/sovereign-agent/src/ring/executor.rs` |
| `P4-01` | **P2** | `#/code` | Terminal `<input disabled={termBusy}>` drops focus while running so keyboard `Ctrl+C` cannot cancel command (`Stop` button works) | Inspected (`CodeView.tsx:2352`) | Replace `disabled={termBusy}` with `readOnly={termBusy}` + container `onKeyDown` on `.code-terminal-panel` | **Bucket C (`wJ:p7`)**: `web-gui/src/code/CodeView.tsx` |
| `R2-S3-01` | **P2** | `#/inbox` | `Done` tab shows `Dismiss` button on already-resolved cards (`inb_*`), producing a visual no-op on click | CONFIRMED (`p7`) | `InboxView.tsx` renders `Dismiss` without guarding `!isDone` (`resolved_at == null`) | **Bucket A (`wJ:p2`)**: `InboxView.tsx` |
| `R2-S3-06` | **P2** | `#/settings` | At `390x844` / `760x720`, `.cw-settings-nav` renders as a `2041px` hidden horizontal scroll bar with no wrap/cue (`12–15` sections incl. `Island` off-screen) | CONFIRMED (`p2`) | `@media (max-width: 900px)` in `ring.css` keeps single-row `overflow-x: auto` without `flex-wrap: wrap` | **Bucket D (`wJ:p5`)**: `web-gui/src/ring/ring.css`, `SettingsView.tsx` |
| `R2-P7-03` | **P2** | `#/library` | At `390x844`, `BY COWORKER` filter sidebar buttons overflow right edge (`455..1131 > 390`) | CONFIRMED (`p2`, `p5`) | Library sidebar / coworker pill strip lacks narrow-viewport `flex-wrap: wrap` / `max-width: 100%` | **Bucket D (`wJ:p5`)**: `web-gui/src/ring/ring.css` (+ `LibraryView.tsx` if needed) |
| `R2-P7-04` | **P2** | `#/library` | Clicking `Preview` at `1440x900` mounts `[data-testid="library-preview"]` below fold (`y > 900`) | CONFIRMED (`p5`) | `LibraryView.tsx` mounts preview below table without sticky split-pane or `scrollIntoView` | **Bucket A (`wJ:p2`)**: `LibraryView.tsx` |
| `R2-P7-05` + `R2-P7-06` | **P2** | `#/evidence` & `#/knowledge` | Legacy `"P-12 vibration"` / `"plant SOPs"` copy + `@390x844` `"Deliverables Cross-Check"` tab horizontal clip | CONFIRMED (`p5`) | Hardcoded placeholder/subtitle text in `EvidenceView` / `KnowledgeView`; sub-tab bar lacks wrap | **Bucket C (`wJ:p7`)** or **Bucket A**: `EvidenceView.tsx`, `KnowledgeView.tsx`, `layout.css` |
| `R2-P7-07` | **P2** | `#/vault` | `BACKLINKS` renders underscores in paths (`metrics/cycle_time_s`) as Markdown italics (`metrics/cycletimes`) | CONFIRMED (`p5`) | Backlinks snippet passes unescaped path underscores through `MarkdownText` instead of rendering path/snippet safely or code-fencing path refs | **Bucket A (`wJ:p2`)**: `CompanyVaultView.tsx` |
| `R2-P7-08` | **P2** | `#/chat` + `bots/lead.toml` | `Agent Personas` sidebar row horizontally crops `Doc Writer` & `Monitor`; Lead suggested `"search the internet"` | CONFIRMED crop (`p2`) | Persona strip needs `flex-wrap: wrap` in `chat.css`; `bots/lead.toml` needs explicit offline/air-gap instruction (`Never tell the user to search the internet or external websites`) | **Bucket E (`wJ:p2` / `wJ:p1`)**: `chat.css` + `bots/lead.toml` |

### Non-Overlapping Fix File Map
- **`wJ:p2` (Ring/Core TSX views):** `CompanyVaultView.tsx` (`R2-P7-01`, `R2-P7-07`), `InboxView.tsx` (`R2-S3-01`), `LibraryView.tsx` (`R2-P7-04`)
- **`wJ:p5` (Shared CSS & Settings/Chrome):** `web-gui/src/ring/ring.css`, `web-gui/src/ring/SettingsView.tsx`, `web-gui/src/styles/chat.css` (`R2-S3-06`, `R2-P7-03`, `R2-P7-08` crop, `R2-S3-08` checkbox spacing)
- **`wJ:p7` (Code + Evidence/Knowledge views):** `web-gui/src/code/CodeView.tsx` (`P4-01`), `web-gui/src/views/EvidenceView.tsx` + `KnowledgeView.tsx` + `web-gui/src/styles/layout.css` (`R2-P7-05`, `R2-P7-06`)
- **`wJ:p1` (Orchestrator — Rust Ring loop + `bots/lead.toml`):** `crates/sovereign-agent/src/ring/executor.rs` (`R2-P7-02`), `bots/lead.toml` (`R2-P7-08` offline rule)
