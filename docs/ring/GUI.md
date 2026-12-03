# D3 — MAOS Ring GUI

Two surfaces, one set of React components:

1. **Ring overlay** — a small always-on-top window opened by a global hotkey. For giving a prompt and answering approvals without leaving your work.
2. **Ring workspace** — a full view inside the main app (`#/ring`). For history, the delegation tree, undo, memory and contacts.

Both talk only to the daemon endpoints in [CONTRACTS.md C3/C4](CONTRACTS.md#c3-http-endpoints).

Contents: [G1 Shell decision](#g1-shell-decision-tauri-not-electron) · [G2 Overlay window](#g2-overlay-window-desktop-shell) · [G3 Overlay states](#g3-overlay-states-and-mockups) · [G4 Workspace view](#g4-ring-workspace-view) · [G5 Delegation tree](#g5-delegation-tree) · [G6 Files and components](#g6-files-and-components) · [G7 Porting from C:\maos](#g7-what-to-port-from-cmaos) · [G8 Accessibility](#g8-accessibility-and-keyboard-only-flow) · [G9 Mock server and checks](#g9-mock-server-and-checks)

---

## G1 Shell decision: Tauri, not Electron

**Recommendation: (a) port the overlay to a second Tauri window.**

- The Tauri shell is what ships: NSIS and MSI installers, the offline-install E2E and the sidecar daemon launch are green on it (`docs/status/lead.md`).
- Adopting Electron means bundling Chromium (~100+ MB against today's 14 MB setup.exe), rewriting packaging and the offline-install test, and replacing 964 lines of tested Rust launcher code.
- Everything the old overlay used from Electron has a Tauri v2 equivalent: transparent frameless always-on-top window (`WebviewWindowBuilder`), global shortcut (`tauri-plugin-global-shortcut`), tray (`TrayIconBuilder`), hide/expand IPC (three commands).
- The old overlay's React code has no Electron imports except three `window.maosNative.*` calls and `-webkit-app-region` (survey of `RingOverlay.tsx`).
- Cost of (a): about 1 day of shell work (RING-06) and 1 new capability file.
- **No blocker found.** Two things to verify during RING-06, each with a defined fallback: IPC from a daemon-served (`http://127.0.0.1`) page needs a `remote.urls` capability (fallback in G2.4); global shortcuts do not work on Wayland (fallback in PLATFORMS.md P1).
- What is **not** ported: screen capture (`desktopCapturer`). Ring has no general vision goal.

---

## G2 Overlay window (desktop shell)

File: `desktop/src-tauri/src/main.rs` (existing, 964 lines). The main window code stays as it is.

### G2.1 Window

Created hidden at startup, right after the main window, **only if** the daemon reports Ring enabled (G2.3).

| Property | Value | Note |
|---|---|---|
| label | `ring` | |
| URL | same as the main window's resolved URL, with `#/ring-overlay` appended: `http://127.0.0.1:<port>/?token=<tok>#/ring-overlay` | Reuses `resolve_target_url`. The token bootstrap in `web-gui/src/api/client.ts` already strips `?token=` |
| inner size | 480 × 680 | old Ring was 400 × 640; the file diff needs the extra width |
| min size | 380 × 480 | |
| position | right edge of the monitor that holds the main window, 24 px margin, vertically centred | computed once at creation from `current_monitor()` |
| `decorations` | `false` | |
| `transparent` | `true` | macOS needs `macOSPrivateApi` (PLATFORMS.md P2) |
| `always_on_top` | `true` | |
| `skip_taskbar` | `true` | |
| `shadow` | `false` | the page draws its own border |
| `resizable` | `true` | |
| `visible` | `false` | shown by the hotkey |
| `visible_on_all_workspaces` | `true` | |
| close request | intercepted: hide instead of destroy | the window lives for the whole session, like the old one |

The window does **not** hide when it loses focus. An approval may be waiting; the user hides it with `Esc` or the hotkey.

### G2.2 Hotkey, tray, single instance

- Plugin order in the builder: `tauri_plugin_single_instance` **first**, then `tauri_plugin_global_shortcut`, then `tauri_plugin_notification`.
- Hotkey string comes from `GET /api/ring/config` → `hotkey` (default `Ctrl+Shift+Space`). Env `MAOS_RING_HOTKEY` overrides it (same variable name as the old app).
- Handler: on key **pressed**, toggle: if the window is visible and focused → hide; otherwise show + set focus.
- If registration fails (another app owns the key): try `Ctrl+Alt+R`; if that fails too, register nothing. Either way the tray menu still works. The failure is written to stderr and shown once as an OS notification: "Ring hotkey unavailable — use the tray icon".
- Tray icon (uses the existing `icons/32x32.png`; needs the `tray-icon` feature on the `tauri` crate). Menu: **Open Ring** (toggle overlay), **Open MAOS Sovereign** (show + focus main), **Quit**. Left click = toggle overlay.
- Single instance: a second launch with the argument `--ring` forwards to the running instance and toggles the overlay. This is the Wayland path (PLATFORMS.md P1). A second launch without `--ring` shows and focuses the main window.

### G2.3 How the shell learns that Ring is on

The shell already speaks raw HTTP for `/api/health` (`daemon_is_healthy`). Add one function next to it:

```rust
/// GET /api/ring/config with the bearer token. Returns (enabled, hotkey).
/// Any error, non-200 status, or "enabled": false → None.
fn fetch_ring_config(addr: &str, token: &str) -> Option<RingShellConfig>
```

It sends `GET /api/ring/config HTTP/1.1` with `Host`, `Authorization: Bearer` and `Connection: close`, reads the body, and parses it with `serde_json` (add `serde_json = "1"` to the shell's `Cargo.toml`; it is already in the dependency tree through `tauri`).

- `None` → no ring window, no hotkey, no "Open Ring" tray item. The app behaves exactly as today.
- Called once, after the daemon is healthy and the token is known.

### G2.4 Commands the page may call

Three commands, registered with `invoke_handler`:

| Command | Arguments | Effect |
|---|---|---|
| `ring_hide` | — | hide the `ring` window |
| `ring_expand` | `run_id: Option<String>` | show + focus `main`, then navigate it to `#/ring` (and `#/ring/<run_id>` when given) by evaluating `location.hash = …` in the main webview |
| `ring_notify` | `title: String, body: String` | OS notification through `tauri_plugin_notification` (Rust side). Strings are clipped to 60 and 200 chars |

The page is served by the daemon, a remote origin for Tauri, so the commands need a capability:

`desktop/src-tauri/capabilities/ring.json`

```json
{
  "identifier": "ring",
  "windows": ["ring", "main"],
  "remote": { "urls": ["http://127.0.0.1:*", "http://localhost:*"] },
  "permissions": ["allow-ring-hide", "allow-ring-expand", "allow-ring-notify"]
}
```

`build.rs` must declare the app commands so those permissions exist:

```rust
tauri_build::try_build(
    tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["ring_hide", "ring_expand", "ring_notify"]),
    ),
).expect("tauri build");
```

`tauri.conf.json` and `tauri.bundle.conf.json`: add `"app": { "withGlobalTauri": true }` so the page can call `window.__TAURI__.core.invoke(...)` without adding an npm package.

> **Verify in RING-06:** the exact `remote.urls` pattern syntax and the `AppManifest` call against the Tauri 2.12 sources in the local cargo registry. This is written from the Tauri v2 documentation, not from a build.

**Fallback if remote IPC cannot be made to work** (the page detects it: `window.__TAURI__` is undefined or `invoke` rejects):

| Feature | Fallback |
|---|---|
| Hide on `Esc` | `Esc` clears the input and shows the hint "Press Ctrl+Shift+Space to hide". The hotkey toggle is pure Rust and still works |
| Expand | the button becomes a normal link `#/ring/<run_id>` that the user opens from the main window's Ring nav item; the overlay stores the run id in `localStorage['maos:ring:expand-run']` and the workspace view picks it up on focus (same hand-off the old app used) |
| Notification | none from the page; the shell is not informed. The overlay's own "done" state is the only signal |

No part of running a task depends on IPC.

### G2.5 Not built

Drag-and-drop of files onto the overlay, paste of images, screen capture, hide-on-blur, window position memory.

---

## G3 Overlay states and mockups

State is derived from the event stream by one pure reducer (`ringReducer.ts`).

| State | Entered when | RingMark colour |
|---|---|---|
| `idle` | no active run | grey |
| `thinking` | run started, no `plan` event yet | blue, pulsing |
| `plan` | `plan` received, no step started | blue |
| `running` | a step is `running` | green, pulsing |
| `approval` | an `approval_required` is unresolved | amber |
| `done` | `done.status = completed` | green, steady |
| `partial` | `done.status = partial` or `cancelled` | amber, steady |
| `error` | `error` event or `done.status = failed` | red |
| `interrupted` | snapshot says `interrupted` | amber |
| `disabled` | `GET /api/ring/config` → 404 | grey; text "Ring is switched off in sovereign.toml" |

Width in the mockups is the real 480 px layout.

### idle

```
╭──────────────────────────────────────────────────────╮
│ (○) Ring                               [Expand] [×]  │  ← header is the drag region
│     local · air-gapped · 0 external                  │
│──────────────────────────────────────────────────────│
│                                                      │
│   Ask Ring to do something.                          │
│                                                      │
│   Try:                                               │
│   · Organize my Downloads into project folders       │
│   · Extract the invoice totals into a spreadsheet    │
│   · Email my supervisor the weekly summary           │
│                                                      │
│   Last run: Moved 14 files into 3 folders  [Undo]    │
│                                                      │
│──────────────────────────────────────────────────────│
│ [ Ask Ring…                                 ] [Send] │
╰──────────────────────────────────────────────────────╯
```

The three suggestions come from `GET /api/ring/recipes` (first example of the three highest-priority recipes). "Last run" comes from `GET /api/ring/runs?limit=1` and `GET /api/ring/undo`.

### thinking → plan card

```
│ (◉) Ring · planning…                    [Expand] [×] │
│──────────────────────────────────────────────────────│
│ YOU  Organize the files in Downloads into project    │
│      folders on my Desktop, extract the invoice      │
│      totals into a spreadsheet, and email the        │
│      summary to my supervisor.                       │
│                                                      │
│ ┌ PLAN · 0/8 ──────────────────────────── [Edit] ──┐ │
│ │ ○ Find files in downloads:/                      │ │
│ │ ○ Look at existing folders in desktop:/Projects  │ │
│ │ ○ Move files into folders          ⚠ needs you   │ │
│ │ ○ Find invoices                                  │ │
│ │ ○ Extract invoice_no, vendor, date, total        │ │
│ │     ↳ Plant Analyst                              │ │
│ │ ○ Build spreadsheet                              │ │
│ │ ○ Draft email to priya.nair@plant.local          │ │
│ │ ○ Send email                       ⚠ needs you   │ │
│ └──────────────────────────────────────────────────┘ │
```

- `⚠ needs you` marks steps whose tier is `confirm` or `strict`.
- `↳ <name>` marks a step with an `agent`.
- **Edit** switches the card to edit mode: each `pending` step gets a remove button (`×`) and its title becomes an editable intent field; recipe slots that are pins show as editable fields (`dest: desktop:/Projects`). **Save** sends `POST /api/ring/runs/{id}/plan`. **Cancel edit** discards.

### running feed

```
│ (◉) Ring · working · 12s                 [Stop] [×]  │
│──────────────────────────────────────────────────────│
│ ┌ PLAN · 2/8 ──────────────────────────────────────┐ │
│ │ ✓ Find files in downloads:/            14 files  │ │
│ │ ✓ Look at existing folders                  1    │ │
│ │ … Move files into folders                        │ │
│ │ ○ Find invoices                                  │ │
│ │ …                                                │ │
│ └──────────────────────────────────────────────────┘ │
│ ▸ search_files  downloads:/  → 14 files              │  ← tool chip, expandable
│ ▸ list_dir  desktop:/Projects → 1 entry              │
│   Grouping 14 files…                                 │
```

`[Stop]` sends `POST …/cancel`.

### approval with diff (tier `confirm`)

```
│ (◉) Ring · needs you                     [Stop] [×]  │
│──────────────────────────────────────────────────────│
│ ┌ APPROVE · move files ────────────────────────────┐ │
│ │ Move 14 files into 3 folders under               │ │
│ │ desktop:/Projects                                │ │
│ │ ── new folders ──────────────────────────────    │ │
│ │ + Beta/     + Gamma/     + Invoices/             │ │
│ │ ── Alpha/ (4) ───────────────────────────────    │ │
│ │ [x] Alpha_budget_Q3.xlsx                         │ │
│ │ [x] Alpha_kickoff_notes.docx                     │ │
│ │ [x] Alpha_site_photo.png                         │ │
│ │ [x] report_draft.docx → report_draft (2).docx  ⚠ │ │  ← conflict: renamed
│ │ ── Beta/ (3) ────────────────────────────────    │ │
│ │ [x] Beta_vendor_quote.pdf                        │ │
│ │ …                                    [Show all]  │ │
│ │ 2 files stay in downloads:/ (no group)           │ │
│ │                                                  │ │
│ │ You can undo this afterwards.                    │ │
│ │                        [Deny]  [Allow 14 moves]  │ │
│ └──────────────────────────────────────────────────┘ │
```

- Ops are grouped by destination folder. Unchecking a box adds its `idx` to `exclude_ops`; the Allow button label updates ("Allow 13 moves").
- Each row shows `from` name, and `→ new name` only when it differs.
- With `content` taint a grey line appears above the buttons: `This run read untrusted content: 5 files`. Clicking it lists the sources.
- Focus lands on **Allow**. `Alt+A` allow, `Alt+D` deny.

### approval for email (tier `strict`)

```
│ ┌ SEND EMAIL ── leaves this computer ──────────────┐ │  ← red-amber border
│ │ From  ring@plant.local                           │ │
│ │ To    priya.nair@plant.local   (Priya Nair)      │ │
│ │ Subj  [Invoice totals for November           ]   │ │  ← editable
│ │ ┌──────────────────────────────────────────────┐ │ │
│ │ │ Hello Priya,                                 │ │ │  ← editable textarea
│ │ │                                              │ │ │
│ │ │ I organized this month's files and extracted │ │ │
│ │ │ 5 invoices. The total is 57,744.75.          │ │ │
│ │ │ The spreadsheet is attached.                 │ │ │
│ │ └──────────────────────────────────────────────┘ │ │
│ │ 📎 invoices.xlsx · 7.2 KB · sha256 3fa9…          │ │
│ │ ✓ recipients allowed  ✓ numbers verified         │ │
│ │ This run read untrusted content: 5 files         │ │
│ │ Sends after 10 s. You can cancel in that time.   │ │
│ │                              [Deny]  [Send]      │ │
│ └──────────────────────────────────────────────────┘ │
```

- Focus lands on **Deny**. There is no keyboard shortcut for Send; the user tabs to it and presses Enter.
- If `policy.ok` is false the Send button is disabled and each violation is listed in plain words, for example `✗ sales@acme-vendor.com is outside the allowed domains (plant.local)`.
- If `verifier.unsupported` is non-empty, each unsupported number is underlined in the body and listed; Send stays disabled until the text is edited so the check passes (the page calls nothing to re-check; it sends `edits` and the daemon answers with a new `approval_required` if the edit still fails).
- After Send: a countdown bar `Sending in 8 s… [Cancel send]`. Cancel calls `POST /api/ring/undo/{journal_id}`.

### done with undo

```
│ (●) Ring · done · 68s                    [Expand] [×]│
│──────────────────────────────────────────────────────│
│ ┌ PLAN · 8/8 ✓ ────────────────────────────────────┐ │
│ └──────────────────────────────────────────────────┘ │
│ RESULT                                               │
│ Moved 14 files into 3 folders under desktop:/Projects│
│ Extracted 5 invoices (total 57,744.75).              │
│ Emailed priya.nair@plant.local.                      │
│                                                      │
│ ┌ invoices.xlsx · 7.2 KB ────────────────── [Open] ┐ │
│ └──────────────────────────────────────────────────┘ │
│ ┌ UNDO ────────────────────────────────────────────┐ │
│ │ Moved 14 files into 3 folders          [Undo]    │ │
│ │ Email to priya.nair@plant.local        sent      │ │
│ └──────────────────────────────────────────────────┘ │
│ 0 external connections                               │
│──────────────────────────────────────────────────────│
│ [ Ask Ring…                                 ] [Send] │
```

- `[Open]` uses the existing `downloadArtifact` in `api/client.ts`.
- `[Undo]` calls `POST /api/ring/undo/{journal_id}`, then shows `Undone: 14 files moved back` or, on a partial undo, each failed op with its reason.
- "0 external connections" is read from the existing `GET /api/netmon`; if the status is not `clean` it shows the existing violation text in red.

### partial / error

```
│ (●) Ring · stopped early                             │
│ RESULT                                               │
│ Done: moved 14 files into 3 folders.                 │
│ Not done:                                            │
│ · Send email — you denied the approval               │
│ · Extract totals from scan_INV-1045.png — the text   │
│   could not be read                                  │
│                                    [Undo] [Try again]│
```

`remaining` strings come from `done.remaining`. `[Try again]` puts the original prompt back in the input.

### interrupted

```
│ (●) Ring · interrupted                               │
│ The app stopped while this run was working.          │
│ 3 of 8 steps were finished. Nothing was lost.        │
│                                   [Resume] [Discard] │
```

`[Discard]` only hides the card (the run stays `interrupted` in history).

---

## G4 Ring workspace view

Route `#/ring` (and `#/ring/<run_id>`). New `ActiveView` value `ring`, first item in the Operations group of `VIEW_NAV_ITEMS`.

```
┌ Runs ───────────────┐┌ Run rr_3fa9… · completed · 68 s ────────────────┐┌ Side ──────────────┐
│ [ New run…        ] ││ YOU  Organize the files in Downloads into …     ││ UNDO               │
│ ● Organize Downl… ✓ ││                                                 ││ Moved 14 files [↶] │
│ ● Weekly report   ◐ ││ PLAN 8/8        │ AGENTS                        ││ Trashed 3 dup… [↶] │
│ ● Email Priya     ✗ ││ ✓ Find files    │ lead                          ││                    │
│ ● Dedupe Docs     ✓ ││ ✓ List folders  │ └─ analyst  ✓ 21 s            ││ MEMORY             │
│ …                   ││ ✓ Move files    │      extract 5 invoices       ││ supervisor =       │
│                     ││ ✓ Find invoices │                               ││  Priya Nair    [×] │
│                     ││ ✓ Extract       │                               ││ Alpha → desktop:/  │
│                     ││ ✓ Spreadsheet   │                               ││  Projects/Alpha[×] │
│                     ││ ✓ Draft email   │                               ││                    │
│                     ││ ✓ Send email    │                               ││ CONTACTS           │
│                     ││─────────────────────────────────────────────────││ Priya Nair         │
│                     ││ FEED (every event, newest last)                 ││  priya.nair@…  [×] │
│                     ││ ▸ search_files downloads:/ → 14 files           ││ [+ Add contact]    │
│                     ││ ▸ approval move_files → allowed by local:amit   ││                    │
│                     ││ ▸ artifact invoices.xlsx                [Open]  ││                    │
│                     ││ RESULT …                                        ││                    │
│                     ││─────────────────────────────────────────────────││                    │
│                     ││ [ Ask Ring…                           ] [Send]  ││                    │
└─────────────────────┘└─────────────────────────────────────────────────┘└────────────────────┘
   220 px                 flexible                                           260 px
```

- Runs list: `GET /api/ring/runs?limit=50`, refreshed when a run finishes. Status glyphs: ✓ completed, ◐ partial/interrupted, ✗ failed/cancelled, spinner for active.
- Selecting a finished run loads `GET /api/ring/runs/{id}` then replays `…/events?after=0`.
- The centre uses the **same** `PlanCard`, `StepFeed`, `ApprovalCard`, `DoneCard` components as the overlay, in a wider container.
- Below 900 px width the Side column moves under the centre column.

---

## G5 Delegation tree

Built from `delegation` events. Each node:

```
lead
└─ analyst   ✓ 21 s   "Extract invoice_no, vendor, date, total from 5 invoices"
   └─ (depth 2 would appear here)
```

| Node part | Source |
|---|---|
| name | `bot_id`, shown with the persona name from `GET /api/ring/config` → `agents` |
| glyph | `started` → spinner, `finished` → ✓, `failed` → ✗ |
| time | `finished.ts − started.ts` |
| task | `task` |
| click | expands the node to show `report.summary`, `report.findings` (claim + source) and `report.remaining` |

In the overlay the tree is a compact strip under the plan card that appears only while at least one delegation exists:

```
│ AGENTS  lead ─▶ analyst ◉ extracting 3/5             │
```

The `3/5` progress text is the `summary` of the latest `step_result` whose `agent_path` ends with that agent.

While a node is `started`, its connector line animates (CSS dash offset, disabled under `prefers-reduced-motion`). This is the "delegation is alive" moment in the demo.

---

## G6 Files and components

All new files live under `web-gui/src/ring/`. No new npm dependency.

| File | Content |
|---|---|
| `ringTypes.ts` | TypeScript types mirroring CONTRACTS C3–C5: `RingRunSummary`, `RingPlan`, `RingPlanStep`, every event payload, `FileOpsPreview`, `EmailPreview`, `AgentReport` |
| `ringClient.ts` | `getRingConfig`, `startRun`, `listRuns`, `getRun`, `streamRunEvents(runId, after, onEvent, signal)` (same hand-written `fetch` + reader SSE parsing as `streamChat` in `api/client.ts`, plus the `id:` line), `cancelRun`, `resumeRun`, `editPlan`, `decideRingApproval(id, allow, edits?, excludeOps?)`, `listUndo`, `undoJournal`, `listRecipes`, memory and contacts calls. Uses `authHeaders()` from `api/client.ts` |
| `ringReducer.ts` | `RingViewState` and `reduceRingEvent(state, event): RingViewState`. Pure. Also `visualState(state)` → the G3 state name |
| `useRingRun.ts` | Hook: holds `RingViewState`, starts a run, subscribes to the stream, reconnects with `after = last seq` after a network error (3 tries, 1 s apart), exposes `approve`, `deny`, `cancel`, `resume`, `undo` |
| `native.ts` | `ringNative.hide()`, `.expand(runId)`, `.notify(title, body)`; each returns `false` when Tauri IPC is unavailable (G2.4 fallback) |
| `RingMark.tsx` | The ring glyph; CSS animation, not SMIL |
| `PlanCard.tsx` | Checklist + edit mode |
| `StepFeed.tsx` | Tool chips, live text, `aria-live` region |
| `ApprovalCard.tsx` | Switches on `preview.kind`: `FileOpsDiff`, `EmailPreview`, `MemoryPreview`, `UndoPreview`, `StepPreview` (all in this file) |
| `DelegationTree.tsx` | Full tree and compact strip (`variant="strip"`) |
| `DoneCard.tsx` | Result, artifacts, undo list, partial/interrupted variants |
| `RingOverlay.tsx` | The overlay page |
| `RingWorkspaceView.tsx` | The workspace view, including the Side column |
| `ring.css` | All Ring styles. Uses existing tokens only: `--surface`, `--surface-elevated`, `--border`, `--text`, `--text-muted`, `--status-green/amber/red/blue`, `--focus-ring`, `--radius-panel`, `--radius-control` |

Existing files changed:

| File | Change |
|---|---|
| `web-gui/src/main.tsx` | If `location.hash` starts with `#/ring-overlay`, render `<ThemeProvider><RingOverlay/></ThemeProvider>` **without** `SessionProvider` (the overlay must not start the 3 s and 8 s polling loops). Otherwise unchanged |
| `web-gui/src/App.tsx` | `readViewFromHash` accepts `ring` and `ring/<run_id>`; render `<RingWorkspaceView/>` for it |
| `web-gui/src/types.ts` | add `'ring'` to `ActiveView` |
| `web-gui/src/components/ActivityBar.tsx` | add the Ring item to `VIEW_NAV_ITEMS` (hidden when `getRingConfig()` returned 404) |
| `web-gui/src/styles/layout.css` | no change; Ring styles are in `ring.css`, imported by the two Ring pages |
| `web-gui/mock/server.mjs` | Ring mock (G9) |

### Overlay page specifics

- On mount: set `html`, `body`, `#root` backgrounds to `transparent` (restore on unmount).
- Panel: `background: color-mix(in srgb, var(--surface) 82%, transparent)`, `border: 1px solid var(--border)`, `border-radius: var(--radius-panel)`, `height: 100vh`. No `backdrop-filter` (it is slow on WebView2 over a transparent window and the old overlay did not use it either).
- When `prefers-reduced-transparency` matches, or the shell adds `?opaque=1` to the URL (Linux without a compositor, PLATFORMS.md P2), the panel background is `var(--surface)`.
- Header has `data-tauri-drag-region`; every button inside the header has `data-tauri-drag-region="false"`.
- On mount, on window `focus`, and after every `done`: focus the input.
- One run at a time. While a run is active the input is disabled and shows "Ring is working…". A `409 run_active` on start attaches to the returned `run_id` instead of showing an error.
- On mount: `GET /api/ring/runs?limit=1`; if that run is `running`, `waiting_approval` or `interrupted`, attach to it. This is what makes "hide, come back later" work.
- On `done` while the window is not focused (`document.hasFocus() === false`): `ringNative.notify("Ring finished", summary)`.
- On `approval_required` while not focused: `ringNative.notify("Ring needs you", summary)`.

---

## G7 What to port from `C:\maos`

`C:\maos` is read-only. Copy code by hand; do not import from it.

| Old file | Port | How |
|---|---|---|
| `RingStreamPanels.tsx` (403 lines, pure) | **Yes** | `RingMark` → `RingMark.tsx` (replace SMIL `<animate>` with a CSS keyframe so reduced-motion works). `RingPlanChecklist` → base of `PlanCard`. `RingArtifactCard` → inside `DoneCard`. `RingLiveText` → inside `StepFeed`. `ringVisualStateForRun` → rewrite as `visualState` over the new events. Drop `RingBottomLine` and `RingMemoryNote` (industrial copy) |
| `RingWorkspace.tsx` leaf components | **Yes, the leaves only** | `RingUserMessage`, `RingToolChip` (keep `aria-expanded`), `RingApprovalCard` (becomes the frame of `ApprovalCard`), `RingApprovalResolved`, `RingFinalAnswer` |
| `RingWorkspace.tsx` container (1420 lines) | **No** | Tied to `apiAdapter`, industrial telemetry, cockpit routes. `RingWorkspaceView.tsx` is new |
| `RingOverlay.tsx` (659 lines) | **Layout and keyboard behaviour** | Keep: autofocus on show, `Esc` hides, `ArrowUp` recalls the last prompt, smooth scroll to newest, transparent-body mount effect, the amber "needs you" banner. Replace: polling (`pollIntervalMs`) → SSE; `maosNative.*` → `native.ts`; threads → none; `-webkit-app-region` → `data-tauri-drag-region` |
| `RingThreads.tsx` | **No** | Ring has runs, not threads. The roles list is industrial |
| `RingAttachments.tsx` | **No** | Out of scope (G2.5) |
| `ring-overlay-host.cjs` | **Behaviour only** | Toggle logic, never-destroy window, hotkey choice and its reasoning, tray menu wording |
| Colours | **Values, not names** | The old Ring's CSS variables are undefined in its `theme.css`; the inline fallbacks are what rendered. Use the new app's tokens listed in G6 instead |

Known defects in the old code that must not be copied: no focus move to the approval card; `Esc` handled only on the input; no `aria-live` on the transcript; drag region swallowing clicks on the mark; pulse ignoring reduced motion.

---

## G8 Accessibility and keyboard-only flow

A complete task with no mouse:

| Step | Keys |
|---|---|
| Open the overlay | `Ctrl+Shift+Space` |
| Type the prompt, send | type, `Enter` |
| Read the plan | `Tab` to the plan card; `↑`/`↓` move between steps (roving tabindex) |
| Edit the plan | `Alt+P` toggles edit mode; `Tab` through fields; `Delete` on a step removes it; `Ctrl+Enter` saves; `Esc` leaves edit mode |
| Stop the run | `Ctrl+.` |
| File approval appears | focus moves to **Allow** automatically; `Space` toggles a focused checkbox; `Alt+A` allow, `Alt+D` deny |
| Email approval appears | focus moves to **Deny**; `Tab` to subject, body, Send; `Enter` on Send |
| Cancel a queued email | `Alt+U` |
| Open the spreadsheet | `Tab` to **Open**, `Enter` |
| Undo | `Alt+U` when no email is queued (undoes the newest journal shown in the done card) |
| Expand to the workspace | `Alt+E` |
| Hide | `Esc` (anywhere in the overlay, handled on `window`, not only on the input) |
| Recall last prompt | `ArrowUp` in an empty input |

Rules:

- The approval card is `role="dialog"` with `aria-modal="true"`, `aria-labelledby` its title, and a focus trap. `Esc` inside it does **not** deny and does **not** hide; it moves focus to **Deny**. (Hiding the window with an approval pending is done with the hotkey; the approval keeps waiting until its timeout.)
- `StepFeed` is `role="log"` with `aria-live="polite"`; each finished step adds one line. Streaming tokens are not announced word by word; the final text is announced once.
- State changes (`needs you`, `done`, `stopped early`) are announced through one `role="status"` element in the header.
- Errors use `role="alert"`.
- The plan list is `role="list"`; each step has an `aria-label` such as "Step 3 of 8, Move files into folders, needs your approval, pending".
- The diff list rows are real `<input type="checkbox">` with labels "Move Alpha_budget_Q3.xlsx to Alpha".
- Colour is never the only signal: every state has a glyph and a word.
- All animation is CSS and is removed under `prefers-reduced-motion`.
- Minimum target size 28 × 28 px; visible focus ring uses `--focus-ring`.
- High-contrast theme: `ring.css` uses tokens only, so `[data-theme='high-contrast']` works without extra rules.
- Text is selectable in results, feed and previews (`user-select: text`).

---

## G9 Mock server and checks

`web-gui` has no test runner. Checks are a mock scenario, a development self-check, and a manual list.

### Mock (`web-gui/mock/server.mjs`)

Add, with `ring.enabled = true` behaviour:

- `GET /api/ring/config`, `GET /api/ring/recipes`, `GET /api/ring/runs`, `GET /api/ring/runs/:id`, `GET /api/ring/undo`, `POST /api/ring/undo/:id`, memory and contacts routes returning small fixed data.
- `POST /api/ring/runs` → creates an in-memory run and starts a scripted timeline.
- `GET /api/ring/runs/:id/events` → SSE with `id:` lines, honouring `after`.
- The scripted timeline plays the A4 demo task: `run_started`, `route`, `plan`, steps with 600 ms gaps, a `file_ops` `approval_required` that waits for `POST /api/approvals/:id`, a `delegation` pair, an `artifact`, an `email` `approval_required`, `undo_available`, `done`.
- Prompt containing the word `fail` → timeline ends with `done.status = "partial"` and two `remaining` lines. Prompt containing `interrupt` → the snapshot reports `interrupted`.
- Env `MOCK_RING=off` → every `/api/ring/*` returns 404 `ring_disabled`.

### Development self-check

`ringReducer.ts` exports `selfCheckRingReducer()`: it feeds a fixed list of 14 events through `reduceRingEvent` and compares the resulting `visualState` sequence with the expected one (`thinking, plan, running, running, approval, running, …, done`). `RingOverlay` calls it once when `import.meta.env.DEV` is true and logs `console.error("ring reducer self-check failed", diff)` on mismatch.

### Manual smoke list (run in RING-05, RING-06, RING-13 against the mock, then against the daemon)

1. `npm run build` passes with zero TypeScript errors.
2. `http://localhost:5173/?token=demo-token#/ring-overlay` shows the idle state; the console has no self-check error.
3. Send the demo prompt: plan card appears, steps tick, the diff approval appears with focus on Allow.
4. Uncheck one row → button label count drops by one; Allow → run continues.
5. Email approval: focus on Deny; edit the subject; Send → countdown → done card.
6. Undo → "Undone" line.
7. Whole flow again using only the keyboard (G8 table).
8. `fail` prompt → partial state lists two remaining items.
9. `MOCK_RING=off` → overlay shows the disabled text; the Ring nav item is absent in the main app.
10. In the Tauri shell: hotkey toggles the overlay; `Esc` hides; tray menu items work; Expand focuses the main window on `#/ring/<run_id>`.
11. Theme set to light and to high-contrast: every card is readable.
