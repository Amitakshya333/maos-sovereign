# MAOS Sovereign desktop UI: redesign plan

Status: draft v1, 2026-12-29. Waiting for the owner's approval. Nothing is built yet.

Scope: `web-gui/` (the React app that the Tauri shell in `desktop/` shows). No daemon change, no Rust change, no new npm dependency.

## 1. Why it looks unfinished today

Found by reading the code, not by looking at the running app (see section 9).

| # | Finding | Where |
|---|---|---|
| F1 | Two design truths. `docs/coworker/DESIGN.md` D1 and `styles/tokens.css` disagree on colours, type sizes and radii. The TUI desk uses a third palette. | `tokens.css`, `DESIGN.md`, `crates/sovereign/src/tui/desk/tone.rs` |
| F2 | Two generations of UI live side by side. The coworker views (`src/ring/`, `cw-*` classes) and the older workstation views (`src/views/`, `layout.css` classes) have different buttons, cards, headers, tables and empty states. | `ring.css` 5959 lines, `layout.css` 3895 lines |
| F3 | Navigation hides most of the app. 19 views; the rail shows 5 and puts 14 in a `...` popover with pin toggles. Vault, Memory, Contacts and Knowledge use the same icon. | `IconRail.tsx`, `ActivityBar.tsx` `VIEW_NAV_ITEMS` |
| F4 | The top bar is crowded and duplicates the rail: brand, breadcrumb, island, search chip, VRAM chip, sovereignty badge, drawer button, a settings popover (the rail has a second, different settings popover), window controls. | `Header.tsx`, `IconRail.tsx` |
| F5 | No shared page frame. Each view builds its own title, toolbar, loading, empty and error states. | every `*View.tsx` |
| F6 | 436 one-off values for shadow, gradient, blur, radius and font size outside the tokens. | `ring.css` 165, `layout.css` 120, `notch.css` 105, `dive.css` 30 |
| F7 | The Visi face has no placement rule. It is drawn at 96 px as a free-standing button in the empty chat, and at other sizes elsewhere, with no frame. | `RingWorkspaceView.tsx:2427`, 15 files use `MaosVisi` or `CoworkerAvatar` |
| F8 | Dead code that still shapes the CSS: `NavigationSidebar.tsx`, `LiquidGlassFilters.tsx`, the `ActivityBar` component (only its `VIEW_NAV_ITEMS` export is used). The README still describes "Clear Liquid Glass". | `src/components/` |

## 2. The look: "Desk"

One product, two shells. The desktop app takes the palette and the calm of the new TUI desk (commit `19425d5`), so the terminal app and the desktop app read as the same thing. The finish comes from the CLI tools the owner named: few colours, one accent, hairlines instead of boxes, mono type for facts, a permanent status line, keys shown next to actions.

Memory rule still holds: Coworkers must feel like a chat with a colleague, not like a code tool. So the chat layout stays; only the finish changes.

### 2.1 Rules

1. **Colour.** Grey scale plus one accent (teal). Green, amber and red only for status. No gradients. No `backdrop-filter` in the main window.
2. **Depth.** Three levels only: `--frame` (rail, title bar, status line), `--canvas` (page), `--surface` (cards, inputs). Separation is a 1 px hairline. Shadow only on things that float (menus, popovers, modals, the island).
3. **Type.** Inter for words. Mono (`--font-mono`) for facts: times, counts, file paths, keys, model names, status line, section labels. Five sizes only (2.2). Weight 400 and 500; 600 for page titles only.
4. **Shape.** Radius 4, 6 or 8. `--radius-pill` only for status dots, avatars' presence dots and the island.
5. **Density.** Rows 32 px, controls 28 px, page padding 24 px, 4 px grid.
6. **Motion.** Hover is instant. State changes 150 ms. Nothing loops except the working indicator.
7. **Words.** `DESIGN.md` D6 stays binding. Section labels are lower-case mono (`needs you · 2`), not ALL CAPS.
8. **Keys.** Every primary action shows its key in a `<kbd>` on the control or in the status line.

### 2.2 Tokens (dark; change values in `tokens.css`, keep every token name)

| Token | Now | New |
|---|---|---|
| `--canvas` | `#111114` | `#0d0e11` |
| `--frame` | `#09090b` | `#090a0d` |
| `--surface` | `#18181c` | `#14161b` |
| `--surface-raised` | `#202026` | `#1c1f26` |
| `--surface-inset` | `#0c0c0e` | `#0a0b0e` |
| `--surface-hover` / `--surface-active` | white 5.5 % / 9.5 % | `#1c1f26` / `#252933` |
| `--text` / `--text-2` / `--text-muted` | `#f4f4f6` / `#c8c8d0` / `#8b8b96` | `#f5f7fa` / `#cad0dc` / `#8c93a3` |
| new `--text-faint` (decoration only, never words) | none | `#4b5162` |
| `--hairline` / `--hairline-strong` / `--border-bright` | white 7 % / 12 % / 24 % | `#1f222a` / `#282c36` / `#3a4050` |
| `--accent` (lines, focus, indicators) | `#0f9e90` | `#14b8a6` |
| `--accent-text` | `#4fd1c5` | `#5eead4` |
| new `--accent-fill` / `--accent-fill-hover` (filled buttons, user bubble; white text) | none | `#0f766e` / `#11857c` |
| `--success` / `--warning` / `--danger` / `--info` | as is | `#34d399` / `#fbbf24` / `#f87171` / `#60a5fa` |
| new `--diff-add-bg` / `--diff-del-bg` | none | `#102820` / `#2c161a` |
| radii input / btn / card / group / bubble / modal | 6 / 6 / 8 / 10 / 12 / 12 | 4 / 6 / 6 / 8 / 8 / 8 |
| type xs / sm / md / lg / xl / 2xl / 3xl / display | 11 / 12.5 / 13.5 / 15 / 16 / 18 / 22 / 28 | 11 / 12 / 13 / 13 / 15 / 15 / 20 / 20 |
| `--rail-w` / `--topbar-h` / `--statusbar-h` | 56 / 40 / 24 | 48 / 36 / 24 |

Light and high contrast: keep the current values (they already match `tone.rs`), add the new tokens (`--text-faint` `#b4b7c0`, `--accent-fill` `#0f766e`, `--diff-add-bg` `#dcf1e5`, `--diff-del-bg` `#f8e0e0`; high contrast `--accent-fill` `#2dd4bf` with black ink, `--text-faint` `#9a9a9a`).

White text on `--accent` `#14b8a6` fails contrast. Point `--bubble-user`, `--cta-bg` and `--primary` at `--accent-fill`, and change every `background: var(--accent)` that carries text to `--accent-fill`.

After this, `DESIGN.md` D1 is rewritten to say exactly what `tokens.css` says. One truth.

## 3. The shell

```
┌────┬─────────────────────────────────────────────────────────────┐
│ ◇  │ maos / inbox        [ search or jump…        ctrl k ]  – □ ✕ │ 36  title bar (--frame)
├────┼─────────────────────────────────────────────────────────────┤
│ ◉  │ Inbox                                          [New task  n] │ page header
│ >_ │ Hand it off. Come back to an answer.                         │
│ ▤ 2│ ─────────────────────────────────────────────────────────── │
│ ↻  │ needs you · 2                                                │
│ @  │   ◉ Analyst   Send the Q3 summary to finance?         09:14  │ page body
│ ▦  │   ◉ Writer    Save 3 files to Reports                 08:51  │
│ ⌁  │ working · 1                                                  │
│    │   ...                                                        │
│ ⚙  │                                                              │
├────┴─────────────────────────────────────────────────────────────┤
│ ● on-device · 0 external · audited   qwen-32b · 9.1/24 GB    2 need you   ctrl k search │ 24 status line
└───────────────────────────────────────────────────────────────────┘
```

### 3.1 Seven places instead of nineteen

Same seven rooms as the TUI desk, plus Mail. Every current view and every `#/<view>` route stays; views in a group share one rail entry and a tab strip under the page header.

| Rail entry | Key | Tabs (existing view ids) |
|---|---|---|
| Coworkers | Alt+1 | `ring` (plus `create-coworker`, `onboarding` as full pages) |
| Code | Alt+2 | `code` |
| Inbox | Alt+3 | `inbox` · `approvals` |
| Routines | Alt+4 | `routines` |
| Mail | Alt+5 | `mail` · `contacts` |
| Library | Alt+6 | `library` (Files) · `vault` (Company vault) · `memory` · `knowledge` (Search) |
| System | Alt+7 | `audit` (Activity) · `models` · `monitor` (Network) · `artifacts`; with developer mode also `evidence` · `cockpit` · `chat` |
| Settings (rail bottom) | Ctrl+, | `settings` |

The `...` popover, the pin feature (`maos:rail:pinned`) and the help popover are removed. Shortcuts move to the command palette, which already lists them.

### 3.2 Parts

| Part | Decision |
|---|---|
| **Title bar** (`Header.tsx`) | Left: brand mark, `maos / <place>` in mono. Centre: one search field, 360 px wide, opens the existing `CommandOverlay`. Right: window controls only. The island stays where `headerLayoutModel.ts` puts it. Remove from the bar: VRAM chip, sovereignty badge, drawer button, settings popover, mode pill. |
| **Rail** (`IconRail.tsx`) | 48 px. Eight icon buttons, 32 px, one distinct icon each. Active = 2 px accent bar on the left edge plus `--text` icon; idle = `--text-muted`. Tooltip shows name and key. Badge on Inbox only. Bottom: Settings, brand mark. |
| **Status line** (`StatusBar.tsx`) | Always visible, mono 11 px, `--frame`. Left: sovereignty badge (same text, same popover, moved from the header), resident model, VRAM. Right: `n need you` (opens Inbox), key hints. Developer mode adds the current extras and the drawer toggle. |
| **Page frame** (new `PageFrame` in `components/kit.tsx`) | Title 20 px/600, one muted sentence under it, actions on the right, optional tab strip, hairline, then the body. Body max-width 960 px for reading pages (Inbox, Routines, Settings, Memory, System tabs); full width for workbench pages (Coworkers, Code, Mail, Library, Vault). |
| **Command overlay** (`CommandOverlay.tsx`) | Restyle only: 560 px, radius 8, mono keys on the right, group labels lower-case mono. Add the entries the removed popovers held: theme, developer mode, reasoning, tool activity. |
| **Token banner** (`App.tsx`) | Becomes a centred sign-in card on an empty canvas while `authNeeded`, not a strip above the app. Same form, same test ids. |
| **Loading** (`App.tsx` Suspense) | `PageFrame` with skeleton rows. No "Loading…" text. |

### 3.3 The kit (new `styles/kit.css` + `components/kit.tsx`)

One of each. Page workers replace their local versions with these and delete the local CSS.

`Button` (primary, secondary, ghost, danger; sm 24, md 28) · `IconButton` · `Input`, `Textarea`, `Select` · `Segmented` · `Switch` (replaces raw checkboxes) · `Tabs` · `Kbd` · `StatusDot` and `Badge` (ok, warn, bad, info, muted) · `SectionLabel` (lower-case mono with count) · `Row` (32 px list row: lead, title, meta, trailing) · `Card` (flat, hairline) · `Table` · `EmptyState` (title, one sentence, one action; copy from `DESIGN.md` D7) · `ErrorState` (what happened, what to do, Retry) · `Skeleton` · `Popover` and `Menu` · `Modal`.

Existing class families fold into the kit: `.btn-primary`, `.icon-btn`, `.cw-mini-btn`, `.ring-link-btn`, `.surface-card`, `.theme-segmented`, `.state-box`, `.kpi-strip`.

### 3.4 Where a face may appear (fixes F7)

Assumption: "the random boy that is just drawn somewhere" is the Visi face. If it is something else, tell the orchestrator before order G3.

- A face is an **identity token**. It is always inside the `CoworkerAvatar` frame: rounded square, radius 22 % of its size, `--surface-raised` fill, hairline.
- Four sizes only: 20 (chips, tabs), 28 (messages, rows), 40 (contact list, page headers), 64 (empty chat, create coworker, face picker preview).
- Places: contact list, message lead, conversation header, Inbox and Routines rows, the island and notch, the empty chat, create coworker, the face picker. Nowhere else, never as decoration.
- Empty chat: a left-aligned block at the reading width: 64 px avatar, `{name} is ready.` at 20 px, one muted sentence, then three suggestion rows. The face is not a button; "Change face" is a ghost button under the sentence.

## 4. Pages

Every page gets: `PageFrame`, kit parts only, the four states (loading skeleton, empty, error, ready), keyboard focus order, no local colour/shadow/radius/font-size values.

| Order | Page | Specific changes beyond the frame |
|---|---|---|
| G3 | **Coworkers** `RingWorkspaceView`, `ContextPanel`, `PlanCard`, `DoneCard`, `ApprovalCard`, `StepFeed`, `DelegationTree`, `CoworkerInspectorDrawer`, `CreateCoworkerView`, `OnboardingWizardView`, `MarkdownText` | Contacts column 280 px, rows 48 px, selected row = `--surface-raised` plus accent bar. Assistant text sits on the canvas with no bubble; user message is an `--accent-fill` bubble, radius 8. Steps are mono lines with a status dot (`● Read invoice_totals.xlsx  2s`), collapsed into the Steps pill when done. Composer: one bordered box, radius 8, model chip and send inside its bottom row, hint line under it in mono (`enter send · shift enter new line · ctrl n new chat`). Cards (plan, done, approval) are flat `Card`s with a mono header line; approval buttons keep their exact labels, order and rules from `DESIGN.md` D3. Right panel 340 px with kit `Tabs`. Face rules 3.4. |
| G4 | **Inbox, Approvals, Routines, Mail, Contacts** `InboxView`, `ApprovalsView`, `RoutinesView`, `MailView`, `ContactsView`, `mail.css` | Inbox: groups as `SectionLabel` + `Row`s; composer on top uses the Coworkers composer. Routines: sentence rows with `Switch` and `Badge`; week calendar on hairline grid, no filled cells except events. Mail: three panes with hairlines, list rows 48 px, reading pane at reading width. |
| G5 | **Library, Company vault, Memory, Knowledge search, Settings** `LibraryView`, `CompanyVaultView`, `MemoryView`, `KnowledgeView`, `SettingsView` | Library: list view is the default (mono size and date columns); grid is the second option. Vault: tree 240 px, note at reading width, graph uses token colours only. Memory: two `SectionLabel` groups, inline edit rows. Settings: left nav 200 px, right side grouped `Card`s, title and description left, control right; `Switch` and `Segmented` from the kit. |
| G6 | **Code** `CodeView`, `CodeComposer`, `CodeDiffView`, `CodeEditor`, `CodeTerminal`, `code.css`, `editor.css`, `terminal.css` | `CODE-WORKSPACE-V2-SPEC.md` stays binding for behaviour. Paint only: panes split by hairlines, tabs from the kit, diff uses `--diff-add-bg` / `--diff-del-bg`, CodeMirror and xterm themes read the tokens (all three themes), composer identical to Coworkers. |
| G7 | **System** `AuditView`, `ModelsView`, `MonitorView`, `ArtifactsView`, `EvidenceView`, `CockpitView`, `ChatView`, `ChatSidebar`, `ChatWorkspacePanel`, `ChatMessageItem`, `TelemetryCharts`, `ContextDrawer`, `chat.css` | Kit `Table` everywhere (mono for ids, times, sizes). KPI strips become one row of `label value` pairs in mono with hairline dividers. Charts use `--accent`, `--text-muted` and status colours only. `ChatView` takes the Coworkers message and composer styles. |
| G8 | **Floating windows** `NotchWindow`, `notch.css`, `RingOverlay`, `FloatingIsland`, `DiveIsland`, `dive.css`, `visi/*.css` | `NOTCH-V2-SPEC.md` stays binding. Token pass only: replace the 135 local shadow/gradient/radius/size values with tokens, same geometry and behaviour. These windows may keep `--glass` and `--shadow-float`. No change to Dive safety UI wording or countdown. |

## 5. Orders

| Order | Job | Needs | Owns |
|---|---|---|---|
| G1 | Tokens, kit, screenshot script, `DESIGN.md` D1 rewrite | nothing | `styles/tokens.css`, `styles/theme.css`, new `styles/kit.css`, new `components/kit.tsx`, `components/icons.tsx`, `docs/coworker/DESIGN.md` D1, new `scripts/gui-shots.ps1` |
| G2 | Shell (section 3) and the reference page: Inbox | G1 | `App.tsx`, `Header.tsx`, `IconRail.tsx`, `StatusBar.tsx`, `CommandOverlay.tsx`, `commandPaletteData.ts`, `WindowControls.tsx`, `BrandMark.tsx`, `ActivityBar.tsx` (becomes `nav.tsx`: data only), shell sections of `layout.css`, `InboxView.tsx`; deletes `NavigationSidebar.tsx`, `LiquidGlassFilters.tsx` |
| **Gate** | Owner looks at the G2 screenshots (shell + Inbox, three themes) and says go or change | G2 | none |
| G3 to G8 | Pages (section 4), all at the same time | Gate | the files named in section 4, plus one new CSS file per page |
| G9 | Final check: delete unused CSS, rewrite `web-gui/README.md`, full screenshot grid, contrast check | all | leftovers in `layout.css`, `ring.css`; `README.md` |

Shared-file rule: `ring.css` and `layout.css` are shared. A page worker moves its own page's rules into a new file next to the view (for example `ring/routines.css`) and deletes them from the shared file. It does not edit rules another page uses; it reports them. The orchestrator merges G3 to G8 one at a time. After G2 nobody edits `tokens.css`, `kit.css`, `kit.tsx` or shell files without the orchestrator.

## 6. Hard rules for every worker

1. Paint and layout only. No change to `api/`, `*Client.ts`, `*Model.ts`, `*Reducer.ts`, `use*.ts`, event names, hash routes, `localStorage` keys or Tauri calls. Exceptions: the navigation data in G2.
2. Keep every `data-testid`. If an element moves, its test id moves with it. Before removing an element, grep its test id in `web-gui/`, `scripts/` and `crates/`.
3. Keep every `aria-label`, `role`, `aria-live` and focus ring (`DESIGN.md` D8).
4. Outside `tokens.css`: no hex colour, no `rgba()`, no numeric `font-size`, `border-radius` or `box-shadow`. Use tokens. G8 may use `rgba()` only through the `--glass*` tokens.
5. All three themes, and `prefers-reduced-motion`.
6. Approval and Dive cards: labels, button order, enabled/disabled rules and timing do not change. A restyle must not make Deny smaller or dimmer than Allow.
7. Copy follows `DESIGN.md` D6; `scripts/check-industry-words.ps1` must pass.
8. No new dependency. No new font file (mono comes from the system stack already in `--font-mono`).
9. Branch `feat/gui-desk` from `main`. One worktree and branch per order. Local commits only: no push, no pull request, no merge into `main`.
10. Blocked or unsure: stop and report in the form of `docs/cli-tui/orders/00-READ-FIRST.md` section 9. Do not guess.

## 7. Done means

Each order, in `web-gui/`:

```
npm run build                         type check and bundle, no errors
node --test                           the existing *.test.mjs files pass (confirm the exact command in G1 and write it here)
pwsh -NoProfile -File ../scripts/check-industry-words.ps1
pwsh -NoProfile -File ../scripts/gui-shots.ps1 -Out <folder outside the repo>
```

`gui-shots.ps1` (built in G1): starts `npm run mock` and `npm run dev`, then for every view id and each of dark, light and high contrast runs headless Edge (`msedge --headless --screenshot --window-size=1440,900 --virtual-time-budget=5000 "http://localhost:5173/?token=demo-token#/<view>"`), again at 1024x700, then stops only the two servers it started. G1 runs it once on `main` first: that set is the "before".

Checks the worker reports with its before and after screenshots:

- Rule 4 grep is empty for the files it owns.
- No text or control is clipped at 1024x700 and 1440x900.
- Text contrast is at least 4.5:1 in all three themes (`--text-faint` is never used for words).
- Every page shows its loading, empty and error state (the mock server can be stopped to force the error state).
- Tab reaches every control; focus is visible.

G9 also checks: `layout.css` + `ring.css` together are under 5000 lines (9854 today), no file imports a deleted component, and the installed desktop build (`scripts/package-windows.ps1`, owner's machine) opens with the custom title bar draggable and the notch in place.

Report format: the one in `docs/cli-tui/orders/00-READ-FIRST.md` section 8, with `ORDER G<n>`.

## 8. Not in this plan

A light-first redesign, new features on any page, a new mascot or new face art, a mobile layout (the 900 px dock code is removed, the window minimum stays desktop), animation beyond 2.1 rule 6, changes to the TUI, changes to the daemon or its mock data, renaming CSS tokens or `cw-*` classes for tidiness.

## 9. Not checked while writing this

- The running app was not opened. Findings F1 to F8 come from the source. The G1 "before" screenshots are the first visual record; if they show a problem this plan misses, the orchestrator adds it before the gate.
- Edge's install path and the exact `node --test` invocation were not confirmed.
- `scripts/verify-chat-command-center.mjs` reads `web-gui/src/views/chat.css`, which does not exist (the file is `styles/chat.css`). It may already fail on `main`. G7 runs it before and after and reports; fixing the script is the orchestrator's call.
- Per-page detail in section 4 is at the level of rules, not pixels. The gate after G2 is where the owner fixes the look before six workers repeat it.
