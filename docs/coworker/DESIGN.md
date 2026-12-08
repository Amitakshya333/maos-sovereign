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
- **Sans:** `"Inter Variable", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif`. Bundle Inter locally, because we are air-gapped (OFL licence).
- **Mono:** `ui-monospace, "Cascadia Mono", Consolas, monospace`.
- **Scale (size / line height):** xs 12/16 · sm 13/18 · md 14/20 (**body**) · lg 15/22 · xl 16/22 · 2xl 18/24 · 3xl 24/30 · display 32/38.
- **Weights:** 400 body · 500 labels · 600 titles · 700 only the display size.

### D1.2 Space, size, radius
- **Spacing** on a 4 px grid: 2 · 4 · 6 · 8 · 12 · 16 · 24 · 32.
- **Control heights:** 24 (xs) · 28 (sm) · 32 (md) · 36 (lg) · 40 (xl).
- **Radius:** 6 for inputs and chips · 8 for buttons · 14 for cards · 16 for grouped lists · 22 for message bubbles · 999 for pills · 30 for modals.

### D1.3 Colour

| Token | Dark (default) | Light |
|---|---|---|
| `--canvas` (app background, sidebars) | `#18181a` | `#f4f4f5` |
| `--frame` (icon rail, title bar) | `#0e0e10` | `#e7e7ea` |
| `--surface` (cards, assistant bubble) | `#212124` | `#ffffff` |
| `--surface-raised` (hover, popovers) | `#28282c` | `#fafafa` |
| `--text` / `--text-2` / `--text-muted` | `#f5f5f5` / `#d6d6d8` / `#94949a` | `#141416` / `#3a3a3e` / `#6b6b72` |
| `--hairline` / `--hairline-strong` | `rgba(255,255,255,.05)` / `.08` | `rgba(20,20,22,.08)` / `.12` |
| `--accent` (**MAOS teal**) | `#14b8a6` (hover `#2dd4bf`, text `#5eead4`) | `#0d9488` (hover `#0f766e`, text `#0f766e`) |
| `--success` / `--warning` / `--danger` | `#34d399` / `#fbbf24` / `#f87171` | `#16a34a` / `#d97706` / `#dc2626` |
| `--glass` | `rgba(33,33,36,.78)` + `backdrop-filter: blur(16px)` | `rgba(255,255,255,.78)` + blur |

**Rules:**
- Cards are **flat**: a 1 px hairline and no shadow.
- Only floating surfaces (popovers, menus, the island, modals) get a shadow, and only in dark mode: `0 12px 32px rgba(0,0,0,.45)`. Light mode uses `--hairline-strong` instead.
- The **user bubble** is `--accent` filled with white text.
- The **assistant bubble** is `--surface` with no border in dark mode and a hairline in light mode.
- Each coworker has a **chat colour** (D4) that tints only its avatar and its "working" dot, never the bubbles.

### D1.4 Motion
- Hover changes snap (0 ms).
- State transitions use 120–240 ms `cubic-bezier(.2,.8,.2,1)`.
- Respect `prefers-reduced-motion`: no shimmer and no fades, instant swaps.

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
