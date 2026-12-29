# MAOS Coworker design brief

Status: 2026-12-09, written by Claude (reviewer and architect). It is binding for every UI package: CW-03b, CW-06 and CW-12.

Sources:
- The owner's 17 screenshots of the OpenBot desktop app.
- OpenBot's answers about its own bundle (design tokens, timings, behaviour).
- `RESEARCH.md` R2.

**What we take and what we don't:**
- We take OpenBot's *structure, rhythm and behaviour*: flat surfaces, hairline borders, a chat-app layout, progressive disclosure, calm timing.
- We do **not** take its identity: the fluffy mascot art, the name, the purple user bubbles, the copy word for word.
- MAOS gets its own accent colour, its own avatar style and its own words.

---

## D1 Tokens

The structure follows OpenBot; the values are ours. Put them in one file, `web-gui/src/styles/tokens.css`, as CSS variables. Nothing else in the codebase may hard-code a colour, radius, font size or shadow.

### D1.1 Type
- **Sans:** `'Inter Variable', -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif`. Bundle Inter locally, because we are air-gapped (OFL licence).
- **Mono:** `ui-monospace, 'Cascadia Mono', 'SFMono-Regular', Menlo, Consolas, monospace`.
- **Scale (size / line height):** xs 11/16 · sm 12/16 · md 13/20 (**body**) · lg 13/20 · xl 15/20 · 2xl 15/20 · 3xl 20/28 · display 20/28.
- **Weights:** 400 body · 500 labels · 600 titles · 700 display (`--weight-body`, `--weight-label`, `--weight-title`, `--weight-display`).

### D1.2 Space, size, radius
- **Spacing** on a 4 px grid: 2 · 4 · 6 · 8 · 12 · 16 · 24 · 32.
- **Control heights:** 24 (xs) · 28 (sm) · 32 (md) · 36 (lg) · 40 (xl).
- **Shell dimensions:** `--rail-w: 48px` · `--topbar-h: 36px` · `--statusbar-h: 24px` · `--island-h: 32px` · `--contacts-w: 320px` · `--right-panel-w: 360px`.
- **Radius:** 4 (`--radius-input`) · 6 (`--radius-btn`, `--radius-card`) · 8 (`--radius-group`, `--radius-bubble`, `--radius-modal`) · 999 (`--radius-pill`). Avatars: 5 (sm) · 6 (md) · 8 (lg) · 12 (xl).

### D1.3 Colour

| Token | Dark (default) | Light | High contrast |
|---|---|---|---|
| `--canvas` (app background, sidebars) | `#0d0e11` | `#f8f8fa` | `#000000` |
| `--frame` (icon rail, title bar, status line) | `#090a0d` | `#f0f1f4` | `#000000` |
| `--surface` (cards, assistant bubble) | `#14161b` | `#ffffff` | `#000000` |
| `--surface-raised` (popovers, raised panels) | `#1c1f26` | `#ffffff` | `#141414` |
| `--surface-inset` (inputs, insets) | `#0a0b0e` | `#f2f3f6` | `#000000` |
| `--surface-hover` / `--surface-active` | `#1c1f26` / `#252933` | `rgba(15, 17, 21, 0.045)` / `0.08` | `#1c1c1c` / `#2e2e2e` |
| `--text` / `--text-2` / `--text-muted` | `#f5f7fa` / `#cad0dc` / `#8c93a3` | `#111317` / `#383b42` / `#5c606b` | `#ffffff` / `#ffffff` / `#f5f5f5` |
| `--text-faint` (decoration only, never words) | `#4b5162` | `#b4b7c0` | `#9a9a9a` |
| `--hairline` / `--hairline-strong` / `--border-bright` | `#1f222a` / `#282c36` / `#3a4050` | `rgba(15, 17, 21, 0.08)` / `0.14` / `0.26` | `#ffffff` / `#ffffff` / `#ffffff` |
| `--accent` (lines, focus, indicators) | `#14b8a6` (hover `#2dd4bf`, text `#5eead4`) | `#0f766e` (hover `#0d625b`, text `#0f766e`) | `#2dd4bf` (hover `#5eead4`, text `#5eead4`) |
| `--accent-fill` / `--accent-fill-hover` (filled controls, user bubble) | `#0f766e` / `#0d665f` (`--accent-ink: #ffffff`) | `#0f766e` / `#0d625b` (`--accent-ink: #ffffff`) | `#2dd4bf` / `#5eead4` (`--accent-ink: #000000`) |
| `--accent-subtle` | `rgba(15, 158, 144, 0.12)` | `rgba(15, 118, 110, 0.10)` | `rgba(45, 212, 191, 0.25)` |
| `--success` / `--warning` / `--danger` / `--info` | `#34d399` / `#fbbf24` / `#f87171` / `#60a5fa` | `#1a8754` / `#b4690e` / `#c43232` / `#1d6fa5` | `#00ff00` / `#ffff00` / `#ff6666` / `#00ffff` |
| `--diff-add-bg` / `--diff-del-bg` | `#102820` / `#2c161a` | `#dcf1e5` / `#f8e0e0` | `#003300` / `#330000` |
| `--glass` / `--glass-island` | `rgba(24, 24, 28, 0.90)` / `rgba(15, 15, 18, 0.94)` | `rgba(255, 255, 255, 0.92)` / `rgba(17, 19, 23, 0.94)` | `rgba(0, 0, 0, 0.92)` / `#000000` |
| `--glass-border` | `rgba(255, 255, 255, 0.12)` | `rgba(15, 17, 21, 0.14)` | `#ffffff` |
| `--shadow-float` | `0 8px 24px rgba(0, 0, 0, 0.48), 0 1px 2px rgba(0, 0, 0, 0.36)` | `0 6px 20px rgba(15, 17, 21, 0.10), 0 1px 3px rgba(15, 17, 21, 0.06)` | `none` |
| `--focus-ring` | `2px solid var(--accent)` | `2px solid var(--accent)` | `2px solid #ffff00` |

**Rules:**
- Cards are **flat**: a 1 px hairline and no shadow (`--shadow-none`).
- Only floating surfaces (popovers, menus, the island, modals) get `--shadow-float`. High contrast uses `none`.
- Filled primary controls and the **user bubble** (`--bubble-user`, `--cta-bg`, `--primary`) use `--accent-fill` (hover `--accent-fill-hover`) with `--accent-ink` so text passes WCAG >= 4.5:1.
- The **assistant bubble** is `--surface` with no border in dark mode and a hairline in light mode.
- Each coworker has a **chat colour** (D4) that tints only its avatar and its "working" dot, never the bubbles.

### D1.4 Motion
- Hover changes snap (`--dur-hover: 0ms`).
- State transitions use `--dur-state: 150ms` and chunk transitions `--dur-chunk: 240ms` with `--ease-standard: cubic-bezier(0.2, 0.8, 0.2, 1)`.
- Respect `prefers-reduced-motion`: durations drop to `0ms` (`0.001ms` on animations/transitions), no shimmer and no fades.

---

## D2 Layout (desktop and web-gui)

```
┌──┬──────────────┬───────────────────────────────────────────┬──────────┐
│  │ Search  ⧩  ＋ │ [Analyst] [Q3 budget ✕] [+]   Model·Auto ▾ ⊟│ Files    │
│R │ All  Unread  │                                           │ Threads  │
│A │ ┌──────────┐ │           Today 09:12                     │ Settings │
│I │ │◉ Analyst │ │  ┌───────────────────────┐                │ ─────────│
│L │ │ last msg…│ │  │ assistant bubble      │                │ (panel   │
│  │ │    09:14 │ │  └───────────────────────┘                │  content)│
│  │ ├──────────┤ │                    ┌──────────────┐       │          │
│  │ │◉ Monitor │ │                    │ user bubble  │       │          │
│  │ │ …        │ │                    └──────────────┘       │          │
│  │ └──────────┘ │  ▸ Steps · 5 steps · 1 saved · 31s        │          │
│  │              │ ┌─────────────────────────────────────┐   │          │
│⚙ │              │ │ ＋  Message Analyst…            ◯  ↑ │   │          │
└──┴──────────────┴─┴─────────────────────────────────────┴───┴──────────┘
         ▲ the island (top centre, floating): "◉ Analyst · Working"
```

| Region | Spec |
|---|---|
| **Icon rail** (56 px, `--frame`) | Top: Coworkers · Routines · Inbox · Activity · Library · `⋯` (an overflow menu with pin toggles, like OpenBot's). Bottom: Help · Settings · org logo. Icon buttons are 36 px with a tooltip and an `aria-label` |
| **Contacts column** (320–360 px, resizable, collapsible) | Search with filter, then **＋ New coworker**. Tabs **All / Unread**. Each row is a **coworker, chat-app style**: 44 px avatar, name, time of the last message, a one-line preview of the last message, an unread dot, and a working indicator (three small dots on the avatar). The old "COWORKERS + Today/Yesterday threads" split goes away; threads live inside a coworker (header tabs) |
| **Header** | Thread tabs for the current coworker (`[Coworker] [thread ✕] [+]`), a **model chip** on the right (`Auto ▾`, with specific models inside the popover), and the right-panel toggle. **No IDs, ever** |
| **Conversation** | Centred date separators ("Today 09:12"). Bubbles follow D3. The composer is a **pill** fixed at the bottom: `＋` (attach and file chips) · text · send circle. The send button is accent-coloured when there is input and becomes a stop square while working |
| **Right panel** (toggle, about 380 px) | Tabs: **Overview** (the CW-03 context panel: working on this / files / learned / waiting / routines / undo) · **Files** (this chat's files with search and sort, plus "Workspace folder") · **Threads** · **Settings** (the coworker's settings, D6). Each tab has an empty state (D7) |
| **Island** (top centre, floating pill) | Black glass, 36 px tall, shown **only** while something is happening: `◉ Analyst · Working` (accent spinner) · `2 need you` (warning dot) · `Routine ran · 1 update`. Click opens it. It is the same component as the hotkey overlay's collapsed state |
| **Coworker dock** (optional, right edge) | Avatars of coworkers that are working now, plus `＋`. Click switches to that coworker. It hides when none are working |

**Dropped as wrong for a sovereign product:**
- OpenBot's in-app web browser panel and Terminal panel (a security surface).
- Voice (stretch, later).
- Billing, invites, "Load remote content" and the token-streak profile.

---

## D3 Conversation behaviour (timings taken from OpenBot)

1. **0 ms:** the user bubble appears. If a turn is already running, the new message sits in a **queue banner** above the composer ("Will send when Analyst finishes · Cancel").
2. **400 ms:** the loading indicator appears, but only if nothing has arrived yet. Instant replies never flash a spinner.
3. **750 ms:** the activity row appears under the avatar.
   - The avatar gets a **working ring**: a slow accent pulse, which is our signature and ties to the "Ring" name.
   - Next to it is a shimmering label. It shows the current step in plain words ("Reading invoice_totals.xlsx…"). When there is no step, it rotates calm lines: "Working on it…", "Checking the numbers…", "Pulling it together…".
4. **5 s:** an elapsed timer appears ("· 12s").
5. **Streaming:** text chunks fade in (300 ms fade, 40 ms gap). Keep the last line anchored for 3 s after the stream ends, so nothing jumps.
6. **Done:** the activity row collapses into the **Steps pill**: `▸ Steps · 5 steps · 1 saved · 31s`.
   - A red badge is added if a step failed.
   - Click expands the plain-language step list. A failed step has "Show error".
   - "Inspect" (in the bubble's hover menu) opens the full Inspector drawer from CW-03.
7. **Reasoning text is never shown inline.** With `ring.display.reasoning = on` it appears only inside the expanded Steps.

**Approval cards** (inline, plus the Inbox, plus the island count):

| Action | Buttons |
|---|---|
| File batch, recipe tool | **Allow** · **Always allow** (only where a narrow standing grant is supported) · **Deny** |
| Outbound email (strict) | **Send** · **Edit** · **Keep draft**. No "Always", ever |
| Payload still loading | **Deny** only |

**Cards don't expire on a short timer.**
- An interactive card waits until the user answers or the run is cancelled; then it reads "This approval is no longer active".
- An **unattended routine card holds for 24 h, then counts as a deny.**
- This replaces the 30-min expiry in PLAN P1.5 (ruling A8).

---

## D4 Coworker identity (ours, not OpenBot's mascots)

- **Avatar:** a rounded-square **"ring token"**. It is a soft radial gradient in the coworker's colour, with a thin inner ring and a two-letter monogram, or one simple line glyph per role template (analyst ▲, monitor ◉, writer ✎, librarian ❏, specialist ✦).
- **Sizes:** 20 (chips) · 28 (bubbles) · 44 (list) · 96 (profile and create).
- **Working state:** the inner ring pulses. Unread state: an accent dot. Needs-you state: a warning dot.
- **Colour picker:** exactly these 16 names, in this order, the canonical list for `avatar_color`: `teal, cyan, sky, blue, indigo, violet, purple, fuchsia, pink, rose, red, orange, amber, lime, emerald, slate`.
  - The UI maps each name to `--avatar-<name>` in `tokens.css`, with one tone per theme.
  - An unknown or missing name falls back to `slate`.
  - There is no shape picker beyond the 5 role glyphs plus monogram.
- These are stored in `bots/*.toml` as `avatar_color` and `avatar_glyph` (ruling A10).

---

## D5 Key screens

| Screen | Spec | Package |
|---|---|---|
| **Create coworker** | A centred column with a 96 px avatar preview, then colour swatches and glyph choice, **Name***, **"What should this coworker help with?"**, a **Model** row, and a **Create coworker** primary button. At the bottom, a horizontally scrolling **Suggestions** row of cards (avatar, name, one-line purpose), filled from `domain.toml` `suggested_coworkers` with generic templates as fallback | CW-12 |
| **Inbox** (the "Threads" board) | A hero heading in our own words, e.g. "Hand it off. Come back to an answer.", then a composer with a coworker picker, "What do you want done?". Below it, groups **Needs you n · Working n · Waiting n · Done** as quiet list rows with a status glyph and coworker chip | CW-06 |
| **Coworker settings** (right panel and full page) | Grouped list cards with section labels: **Brain** (Model · Backup model) · **Look** (Chat colour) · **Knows** (Instructions › · Memories *n saved* › · Skills ›) · **Routines** (› list) · **Danger** (Clear memory · Remove coworker) | CW-06 |
| **Memory** | Two groups: **Always used** and **Used when relevant** (ruling A6). Each line can be edited inline, switched between those two modes, or deleted, plus "Add memory" and "Clear all". The journal is behind "History" with Undo | CW-06 |
| **Routines** | A list and a **week calendar** view. Each routine is a sentence card with an on/off switch and status badges: queued · running · needs attention · done · failed. Each routine has a run history. Create from chat, or by clicking a calendar slot (a form with coworker, name, instruction, schedule, missed-run policy, overlap policy, where it posts) | CW-12 |
| **Library** | Left: All files · Recent · Not in a folder · per coworker. Right: a grid or list with preview. The empty state is in D7 | CW-12 |
| **Settings** | A left nav in sections. **Organisation:** General · Models · Personality. **Coworkers:** Defaults · Memory · Routines. **Data:** Sources · Discovery · Company vault · Retention. **People:** Members · Groups and clearances · Audit log. **This computer:** Appearance · Notifications · Keyboard · Island · Developer mode. The content is grouped cards: title plus description on the left, the control on the right | CW-12 |
| **Company** | PLAN P5.6, in this visual language | CW-12 |

---

## D6 Copy rules

- Write as a colleague would: short, plain, no jargon. Use "Analyst is reading invoice_totals.xlsx…", never "Stage ANALYST running tool read_document".
- **Never show:** run, thread or step IDs, `Turn N`, raw tool names, model file names (outside the model popover), stack traces (outside Inspector or "Show error").
- Domain nouns come from `domain.toml`. UI copy contains no industry words.

---

## D7 Empty states (our copy)

| View | Title / body | Visual |
|---|---|---|
| No coworkers | "Meet your first coworker." / "Connect your data and MAOS suggests who you need." + **Start** | Ghost avatars |
| New chat | "{name} is ready." / "Ask, then watch it work." | Two ghost activity lines |
| No routines | "Set it once. Find it done." / "Coworkers keep their own schedule and leave a note each time." | A ghost week calendar with sample routines from `suggested_routines` |
| No memories | "Tell it once. It remembers." / "{name} saves what it learns in your chats. You can add one yourself." | 2 sample memory chips |
| No files | "No files yet." / "Files you attach and files your coworkers make show up here." | — |
| Inbox clear | "Nothing needs you." / "Routine results and approvals land here." | — |

---

## D8 Accessibility (not optional)

- Every icon button has an `aria-label` and a tooltip.
- Focus rings are visible: 2 px `--accent` with a 2 px offset.
- New replies are announced through `aria-live="polite"`. Approvals use `assertive`.
- Contrast is at least 4.5:1 for text in both themes (check `--text-muted` on `--canvas`).
- Every action is reachable by keyboard: `Ctrl+K` search, `Ctrl+N` new chat, `Esc` closes panels.
