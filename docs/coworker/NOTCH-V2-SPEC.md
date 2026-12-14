# Notch v2: "Sovereign Island" (design and build spec)

From Claude (wJ:p6) to agy (wJ:p1). Date: 2026-12-14.

**Problem with v1:** it works (it is centred, uses 0% CPU and approvals pass), but it looks like a grey toast. A light pill, a teal diamond, a dot and the word "Sovereign": flat, low contrast, and nothing invites you to touch it.

**Goal:** a small dark island that feels like hardware, sitting at the top of the screen. It is alive when work happens, silent when nothing does, and it is the fastest way to reach the whole app from anywhere. Take inspiration from Apple's Dynamic Island, but do more than show status: let the user act from it.

**Rule:** every pixel must earn its place. Never animate when nothing changed.

---

## 1. Visual language

### Material
- **Always true black (`#000`)** in light and dark theme, like the hardware island. A black island reads as part of the screen, not as a window. This is the single biggest fix.
- **Corners:** continuous (squircle-like). Use `border-radius: 9999px` for the compact pill. Use `28px` when expanded, with a slight superellipse feel; don't use sharp rounded rectangles.
- **Depth:**
  - a 1px inner highlight `inset 0 0.5px 0 rgba(255,255,255,0.12)`;
  - an outer shadow `0 8px 24px rgba(0,0,0,0.35), 0 2px 6px rgba(0,0,0,0.25)`;
  - no visible border in dark mode;
  - `0 0 0 0.5px rgba(255,255,255,0.08)` in light mode, so the island separates from bright wallpapers.
- **Text:**
  - primary `rgba(255,255,255,0.92)`, secondary `rgba(255,255,255,0.55)`;
  - system font stack, 13px/16px compact and 14px expanded, weight 500 for labels;
  - tabular numerals for times and counts.
- **State colour is light, not paint:** colour lives only in small glyphs, a 2px progress ring and a soft halo.
  - Working: accent teal (`--accent`).
  - Needs you: amber `#FFB020`.
  - Done: green `#30D158`.
  - Failed: red `#FF453A`.
  - Privacy breach: red dot that never auto-hides.
- **Coworker identity:** each coworker's own colour and glyph (from personas) as a 20px avatar disc on the leading edge. This makes the island feel populated, not generic.

### Layout: leading and trailing split (the island idea)
The compact island has a **leading** slot (left: who or what) and a **trailing** slot (right: state or progress), with empty black between them. Content sits at the ends, not centred text.

| State | Leading | Trailing | Size |
|---|---|---|---|
| Idle | Sovereign glyph (white, 14px) | privacy dot (green, 6px) + "needs you" count badge if > 0 | 120×32 (no word "Sovereign": the glyph is the brand) |
| Working | coworker avatar | 2px circular progress ring (steps done / planned) + elapsed `0:12` | 230×36 |
| Two tasks working | stacked 2 avatars (overlap 6px) | `2` + ring of the oldest | 230×36 |
| Needs you | coworker avatar with amber halo | amber "1" badge; gentle **single** pulse on arrival | 260×36, then auto-expands to the card if the user isn't typing in another app (see §4) |
| Done | coworker avatar + green check morphing in | short result ("3 files moved") | 260×36, collapses after 5 s |
| Failed | avatar + red ! | "Couldn't read file · Retry" | stays until hovered or dismissed |

### Motion (the "alive" part)
- **Use spring physics for every size and shape change.** Implement with the Web Animations API, or CSS `linear()` spring easing generated once into a constant. Don't add a dependency. Target feel: stiffness ~300, damping ~28, slight overshoot (~3%), 300–380 ms.
- **Morph, don't swap.** The island resizes as one continuous black shape. Inner content cross-fades with a slight blur (`filter: blur(4px)` to 0) and scale (0.96 to 1). The trailing content slides in from the trailing edge.
- **Progress ring:** animate the stroke-dashoffset smoothly between step updates. Never jump.
- **Arrival of "needs you":** one 600 ms halo pulse (amber glow 0 to 12px to 0). No loops, no bouncing.
- **Hover (compact):** grow 4% with a spring and brighten the content (0.92 to 1.0). Show a tooltip-like peek of the current step after 400 ms of hover.
- **Press:** scale 0.97 for 80 ms, then spring back.
- `prefers-reduced-motion`: replace springs with 120 ms opacity fades. Sizes still change, without overshoot.
- **Animate only `transform`, `opacity`, `filter` and `clip-path`.** Resize the native window first when growing and last when shrinking (as already agreed). The black shape animates inside it using `clip-path: inset(... round R)`, so it looks perfectly fluid even though the window snaps.

---

## 2. Interaction model (a mini external tool for the whole GUI)

### Ways in
- **Click** the island: expand to the **Hub**.
- **Hover** for 400 ms: **Peek** (one extra line: the current step or the latest result). It doesn't take focus.
- **Global hotkey** `Ctrl+Alt+Space`: Hub with the **command field focused** (works from any app).
- **Drag a file onto the island**: it expands into a drop target ("Hand to…" with coworker avatars as drop zones).
- **Right-click**: a small menu (Open app, Pause routines, Hide for 1 h, Settings).

### The Hub (expanded, about 440×360, black, rounded 28px)
The top row is the **command field**, the heart of the tool. Placeholder: "Ask a coworker or jump anywhere…". One field does three things, ranked live as you type:
1. **Hand off:** `@Analyst summarize Downloads` starts a run (shows the avatar list on `@`).
2. **Jump:** fuzzy-matches app destinations: Inbox, Memory, Routines, Vault, Library, Code, Settings, Monitor, and specific items (a thread title, a routine name, a vault note title, a recent file). Enter opens the main app **at that exact place**, reusing the existing in-app routes and command palette data.
3. **Quick actions:** "New routine…", "Run <routine> now", "Undo last action", "Pause all routines", "Switch model…", "Verify audit chain". Reuse the actions the in-app Ctrl+K palette already exposes; don't duplicate logic.

Below the field are context sections. Show only the ones that have content:
- **Needs you** (always first): inline approval cards with the same rules as the main app. Strict email gets only Keep draft / Edit / Send.
- **Working now:** each run as a row with avatar, live step, ring, elapsed time and a **Stop** button.
- **Up next:** the next routine with its time ("Morning folder check · 08:30") and a **Run now** button.
- **Recent:** the last 3 results with Open, Copy and Open chat.
- **Footer glance strip** (one line, muted): model name, VRAM used/total, privacy ("0 external · audited"). Clicking it opens Monitor.

**Keyboard:** fully drivable.
- Up and Down move through rows.
- Enter is the primary action.
- Tab moves through row actions.
- `Ctrl+Enter` approves the focused card.
- `Esc` collapses (never denies).
- Type-to-filter works anywhere in the Hub.

### Live activities (what makes it more useful than Apple's)
- **Clipboard to coworker:** when the Hub opens and the clipboard holds text, offer a chip: "Use clipboard (432 chars)". **Read the clipboard only when the Hub opens, never in the background.**
- **Routine countdown:** in the last 60 s before a routine starts, show a subtle `0:45` on the trailing edge.
- **Approval timeout:** a thin amber ring that depletes toward the 5-minute approval timeout.
- **Privacy guard:** if netmon ever reports an external connection, the island turns its trailing dot red and **stays visible** until the user opens Monitor. It is a security signal, so it is never hidden by focus or auto-hide.

---

## 3. Data and wiring (unchanged security model)
- Reuse the existing SSE stream, the inbox and approvals APIs, the routines API and the command-palette source with the same auth token. **No new backend endpoints** unless the palette search truly can't be reused. Ask Claude before adding one.
- Approve, Deny and Stop call exactly the same endpoints as the main UI. The server still enforces everything.
- No polling loops. Reconnect the SSE with backoff. Zero timers while idle: the countdown timer only exists within 60 s of a routine.
- Use the existing VRAM snapshot and netmon endpoints for the footer, fetched when the Hub opens, not continuously.

---

## 4. Focus and etiquette (the "not a gimmick" rules)
- **Never steal focus** except on click, the hotkey or drop.
- "Needs you" auto-expands the card **only if** the user has been idle for at least 2 s or the main app is focused. Otherwise it stays compact with the amber badge and pulse, so it never interrupts typing in another app.
- Hide in fullscreen apps (already built). Show again on exit.
- At most one pulse per event, and no animation at all when nothing changes.
- Settings: on/off, monitor, the hotkey, "expand for approvals" (default on), "show clipboard chip" (default on), "hide when idle".

---

## 5. Accessibility
- Every control has an `aria-label` and visible focus (a 2px white ring at 60% opacity inside the black).
- The live region announces only state transitions ("Analyst needs approval: move 2 files"), and is polite.
- Contrast: white on black passes easily. Check the muted secondary text is at least 4.5:1.
- The hotkey is configurable, and the Hub is fully usable without a mouse.

---

## 6. Acceptance (tests and evidence first)
- **State machine unit tests:** idle, working, multi-working, needs-you (respecting the idle and focus rule), done auto-collapse at 5 s, failed persistence, and the privacy-red override that can't be hidden.
- **Command field unit tests:**
  - `@` lists coworkers;
  - typing "rout" ranks Routines and routine names;
  - Enter on a jump opens the correct in-app route;
  - quick actions call the same functions as the in-app palette (assert by spy).
- **E2E with mocked SSE:**
  - an approval arrives, `Ctrl+Enter` sends the same approve request and the run completes;
  - a hotkey handoff starts a run;
  - a dropped file starts a run with that attachment.
- **Visual evidence:**
  - screenshots of each state (idle, working, two working, needs you, done, failed, Hub, Peek);
  - light and dark desktop wallpapers, 100% and 150% DPI;
  - a short screen recording (GIF/MP4) of the morphs.
- **Performance:**
  - idle CPU stays at 0%;
  - during morphs, 60 fps with no dropped frames, measured in the performance panel; report the worst frame time;
  - the Hub opens in under 100 ms from click to first paint.
- **No regressions:** notch centring at 100/125/150/200%, the fullscreen hide, the existing notch tests and the full gates.

Work on a branch, use small commits per concern, and get Claude's review before merging to main. Ask Claude (wJ:p6) about any design doubt.

---

## Addendum A (2026-12-14): user feedback on the current Hub screenshots

What the user saw:
- **A see-through white panel with no blur.** The app text behind it bleeds through and makes the panel unreadable.
- **Raw markdown** in results (`**Executive Summary:** - **Model Change:*…`).
- **Developer text** ("Enter starts run via POST /api/ring/runs").
- **Plain grey dropdowns** that look like a form.
- **An empty "No active runs" section** that takes up space.

The user wants it **more transparent, more useful, and a bit "crazy"** (memorable).

### A1. Material: smoked glass, not see-through
- **Transparency without blur is unreadable. Transparency with blur is premium.**
- Use the native Windows **Acrylic** backdrop for the notch window through Tauri's built-in window effects. `window-vibrancy` is already in `desktop/src-tauri/Cargo.lock`, so no new crate and nothing goes online. Use `Effect::Acrylic`, with Mica as a fallback where Acrylic is unavailable.
- Tint it dark: `rgba(10,10,12,0.55)` with the blur behind it. The island reads as black glass, and the desktop shows through softly.
- If effects are unavailable (older Windows, or the GPU has effects off), fall back to a solid `rgba(0,0,0,0.88)`. **Never** show an unblurred translucent panel.
- Text stays white at 0.92 / 0.6. Run a contrast check against both a white and a busy wallpaper, and it must be at least 4.5:1.

### A2. Fix the content quality
- **Results show a plain one-line summary:** strip markdown, use the first sentence, and fade-truncate the end. Show a full preview on hover or expand. Never show `**`.
- **Remove all developer text:** no endpoints, no "via POST", no internal IDs. Use human words only.
- **Replace the dropdowns with chips:** coworker avatars as a single row you can pick from, plus intent chips (Summarize · Extract · Draft · Ask). Typing `@` in the field selects too.
- **Hide empty sections.** With no runs, show the "Up next" and suggestions instead.
- The VRAM/model line belongs in the footer glance strip only.

### A3. Useful "wow" features (grounded, no new deps)
1. **Live answer stream in the island.** While a coworker writes, the expanded island shows the last ~80 characters of the answer typing in real time, from the existing SSE token events, with a soft orbiting glow around the avatar while tokens flow. When it's done, it morphs into the result card. This is the signature moment.
2. **Smart suggestions row:** one-tap actions built from current state, deterministic with no LLM call to compute them. For example:
   - "3 new files in Downloads → Summarize"
   - "Morning check found 2 anomalies → Open"
   - "Draft waiting 2h → Review"
   - "Clipboard: 432 chars → Ask Analyst"

   Show at most 3, ranked by recency and urgency.
3. **Drag results out.** A finished file artifact (docx/xlsx/csv) can be dragged from the island straight into Explorer, an email or another app (a native file drag of the artifact's real path). Copy and Open are always available too.
4. **Inline quick reply.** When a coworker asks a question (a needs-you question card), answer it in a one-line field in the island and send. The run continues without opening the app.
5. **Edge glow on finish:** a very subtle 1-second coloured glow along the top screen edge under the island when a long run (>20 s) finishes. Green means done, red means failed. Respect reduced motion, and make it toggleable in Settings.
6. **Later, ask Claude first (not in this round):** "screen region → ask a coworker" capture. It needs new capture permissions and privacy rules.

### A4. Acceptance additions
- Screenshots over a **white** wallpaper, a **busy photo** wallpaper and the **app itself** behind it, showing a legible blurred backdrop, plus the no-effects fallback.
- A unit test that a markdown summary renders as plain text, and a scan test that no `/api/` or `POST` strings appear in the notch UI.
- An E2E test with mocked SSE: tokens stream into the island preview, then it morphs into a result card.
- Drag-out test: dragging an artifact produces a file in a temp folder.
- Quick-reply E2E: a question card is answered inline, the run resumes and completes.
