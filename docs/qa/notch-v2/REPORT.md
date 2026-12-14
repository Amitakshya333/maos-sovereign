# Sovereign Island v2 + Addendum A Verification Report

- **Branch:** `feat/notch-v2-island`
- **Verification Harness:** [verify-notch-v2.mjs](file:///C:/maos-sovereign/scripts/verify-notch-v2.mjs) (standalone Node 22+ & headless Microsoft Edge CDP over isolated temp `--user-data-dir`, zero npm dependencies)
- **Diagnostics:** `consoleErrors: 0`, `pageErrors: 0`

## 1. Build & Unit Tests

| Gate | Command | Result | Observed Details |
| --- | --- | --- | --- |
| TypeScript + Vite production build | `.\node_modules\.bin\vite.cmd build` (post `tsc --noEmit`) | **PASS** (Vite) / **Pre-existing `code/*` TS6133** | `vite build` transformed `131` modules cleanly in `3.57s` (`0` TS errors in `web-gui/src/ring/*`; pre-existing unused-variable `TS6133` in untouched `src/code/CodeComposer.tsx` & `src/code/CodeView.tsx`). |
| Pure state & model unit tests | `node --test` (`notchModel`, `commandPaletteData`, `editorModel`, `codeWorkspaceModel`) | **PASS** | `27/27` tests passing (`0` failed, `0` skipped, `185.85 ms`). |
| Desktop Rust Clippy & unit tests | `cargo clippy/test --manifest-path desktop/src-tauri/Cargo.toml --offline --locked` | **PASS** | Clippy `-D warnings` clean (`0`); `45/45` tests passing (`0` failed). |
| Industry-word & zero-hex gates | `scripts/check-industry-words.ps1` & `rg '#[0-9a-fA-F]{3,8}\b' web-gui/src/ring/` | **PASS** | Clean across all scanned dirs; `0` non-token hex matches. |

## 2. End-to-End Suites (`E2E 1`–`E2E 5`)

| Suite | Scenario | Observed Result | Verified Request / UI Output |
| --- | --- | --- | --- |
| **E2E 1** | Approval `Ctrl+Enter` (`approval_required` SSE -> `Ctrl+Enter` -> `done`) | **PASS** | `POST /api/approvals/apr_e2e1` `{ "allow": true }`; Done pill text: `"Moved 3 invoice files cleanly."` |
| **E2E 2** | Live `token` stream + hover Peek + Markdown strip | **PASS** | `[data-testid="notch-stream-tail"]` rendered `"…cycle_time_s metrics and verified North region grew 14.2% quarter-over-quarter."` (`<= 82` chars, zero `**` or backticks); Done pill rendered `"Summary: Updated cycle_time_s and revenue brief ready."` (zero markdown, zero `/api/`, zero `POST `). |
| **E2E 3** | Inline question quick-reply (`card_kind: 'question'`) with pending approval isolation | **PASS** | `POST /api/inbox/inb_q_1/resolve` `{ "action": "answer", "answer": "Archive 2026" }`; `approvalCallsCount: 0`; `[data-testid="notch-approval-card"]` remained mounted (`approvalStillPresent: true`). |
| **E2E 4** | Hub `<100ms`, `'rout'` ranking, `@Analyst` handoff, & Q2 full-5-section scroll + `ArrowDown` | **PASS** | Click-to-paint latency: **`19.6 ms`** (`< 100 ms`); all 5 sections in exact order (`Needs you > Working > Suggestions > Jump & Actions > Recent`); `footerInsideHub: true`; `scrollHeight: 649 > clientHeight: 225`; `ArrowDown` scrolls row 8 into view (`scrollTopAfter: 296`). |
| **E2E 5** | Drag-and-drop file onto Island starts run with attachment | **PASS** | Dropping `weekly_report.csv` attached `[weekly_report.csv]` and opened Hub; submitting `'Summarize attached CSV'` triggered `POST /api/ring/runs` `{ "prompt": "Ask: Summarize attached CSV [weekly_report.csv]", "bot_id": "lead", "client": "gui" }`. |

## 3. Legibility & WCAG Contrast Audit (`>= 4.5:1`)

| Case | Backdrop Attribute | Measured Contrast | Pass (`>= 4.5:1`) | Screenshot |
| --- | --- | --- | --- | --- |
| Solid white wallpaper (`rgb(255,255,255)`) + Win32 DWM acrylic tint (`Color(10,10,12,140)`) | `acrylic` | **`9.72 : 1`** | **PASS** | [legibility-white-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-white-bg.png) |
| Busy geometric wallpaper (white / teal / amber stripes) + Win32 DWM acrylic tint | `acrylic` | **`9.72 : 1`** | **PASS** | [legibility-busy-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-busy-bg.png) |
| Light app UI surface (`#f8fafc` -> `#e2e8f0`) + Win32 DWM acrylic tint | `acrylic` | **`9.75 : 1`** | **PASS** | [legibility-app-ui.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-app-ui.png) |
| Pure CSS fallback (`rgba(6,6,8,0.92)`) over solid white wallpaper (`rgb(255,255,255)`) | `solid` | **`14.84 : 1`** | **PASS** | [legibility-solid-fallback.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-solid-fallback.png) |

## 4. 60fps Morph Performance & Recording

- **Transition sequence sampled:** `working` -> `peek` -> `hub` -> `idle` -> `done`
- **Frames sampled (`requestAnimationFrame`):** `198` frames
- **Average frame delta:** `16.67 ms` (**`60.0 fps`**)
- **p95 frame delta:** `16.80 ms`
- **Worst frame delta:** `16.80 ms`
- **Animated GIF:** [notch-v2-morphs.gif](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/notch-v2-morphs.gif) (`31,829` bytes)

## 5. Captured Visual Asset Inventory (`45` files in `docs/qa/notch-v2/shots/`)

### Visual State Matrix (`40` PNGs: `10` states × `Dark`/`Light` × `100%`/`150%` DPI)

| State | Dark 100% DPI | Light 100% DPI | Dark 150% DPI | Light 150% DPI |
| --- | --- | --- | --- | --- |
| `idle` (`120×32`) | [state-idle-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-idle-dark-100dpi.png) | [state-idle-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-idle-light-100dpi.png) | [state-idle-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-idle-dark-150dpi.png) | [state-idle-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-idle-light-150dpi.png) |
| `working` (`230×36`) | [state-working-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-working-dark-100dpi.png) | [state-working-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-working-light-100dpi.png) | [state-working-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-working-dark-150dpi.png) | [state-working-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-working-light-150dpi.png) |
| `multi-working` (`230×36`) | [state-multi-working-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-multi-working-dark-100dpi.png) | [state-multi-working-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-multi-working-light-100dpi.png) | [state-multi-working-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-multi-working-dark-150dpi.png) | [state-multi-working-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-multi-working-light-150dpi.png) |
| `needs-you` (`260×36`) | [state-needs-you-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-dark-100dpi.png) | [state-needs-you-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-light-100dpi.png) | [state-needs-you-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-dark-150dpi.png) | [state-needs-you-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-light-150dpi.png) |
| `needs-you-card` (`400×176`) | [state-needs-you-card-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-card-dark-100dpi.png) | [state-needs-you-card-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-card-light-100dpi.png) | [state-needs-you-card-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-card-dark-150dpi.png) | [state-needs-you-card-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-needs-you-card-light-150dpi.png) |
| `done` (`260×36`) | [state-done-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-done-dark-100dpi.png) | [state-done-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-done-light-100dpi.png) | [state-done-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-done-dark-150dpi.png) | [state-done-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-done-light-150dpi.png) |
| `failed` (`290×36`) | [state-failed-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-failed-dark-100dpi.png) | [state-failed-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-failed-light-100dpi.png) | [state-failed-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-failed-dark-150dpi.png) | [state-failed-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-failed-light-150dpi.png) |
| `peek` (`300×68`) | [state-peek-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-peek-dark-100dpi.png) | [state-peek-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-peek-light-100dpi.png) | [state-peek-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-peek-dark-150dpi.png) | [state-peek-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-peek-light-150dpi.png) |
| `drop` (`360×112`) | [state-drop-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-drop-dark-100dpi.png) | [state-drop-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-drop-light-100dpi.png) | [state-drop-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-drop-dark-150dpi.png) | [state-drop-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-drop-light-150dpi.png) |
| `hub` (`440×min(440, workArea-24)`) | [state-hub-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-dark-100dpi.png) | [state-hub-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-light-100dpi.png) | [state-hub-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-dark-150dpi.png) | [state-hub-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-light-150dpi.png) |

### Legibility, Live Win11 Build 26300 Runtime & Morph Recording
- [legibility-white-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-white-bg.png)
- [legibility-busy-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-busy-bg.png)
- [legibility-app-ui.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-app-ui.png)
- [legibility-solid-fallback.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-solid-fallback.png)
- [notch-v2-morphs.gif](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/notch-v2-morphs.gif)
- [live-desktop-notch-minimized.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/live-desktop-notch-minimized.png) / [live-swca-hub-white.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/live-swca-hub-white.png) (diagnostic captures showing `DWMSBT_TRANSIENTWINDOW` corner/tint failure & SWCA unblurred Hub text bleed on Build `26300`)
- [live-final-solid-pill-white.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/live-final-solid-pill-white.png) / [live-final-solid-hub-white.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/live-final-solid-hub-white.png) (**shipped default**)

## 6. Live Windows 11 Build 26300 Verification (`maos-sovereign-desktop.exe`)

- **Shipped Default Backdrop:** **`Solid` (`rgba(6, 6, 8, 0.92)` + `SetWindowRgn` + `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND` + `DWMWA_USE_IMMERSIVE_DARK_MODE = 1`)**.
  - `Effect::Acrylic` (`DWMSBT_TRANSIENTWINDOW`) ignored `SetWindowRgn` and painted square grey corners.
  - Runtime-resolved `SetWindowCompositionAttribute` (`ACCENT_ENABLE_ACRYLICBLURBEHIND`, `0xB80A0A0C`) left underlying Edge text unblurred inside the `440px` Hub (`live-swca-hub-white.png`); kept strictly behind `MAOS_NOTCH_ACRYLIC=1`.
  - Removing `SetWindowCompositionAttribute(..., ACCENT_DISABLED)` prevented the Win32 caption repaint (`Notch _ [] X`) inside `SetWindowRgn`.
- **Live HWND & Pixel Measurements (`1920x1080`, `125%` DPI):**
  - Pill HWND rect `(885, 10, 1035, 50)`, `centerDiffX = 0.0 px`, `rgnType = 3` (`COMPLEXREGION`), `rgnBox = (0, 0, 149, 39)`, mean pill luminance `0.0322` idle / `0.0962` active (`< 0.15`), corner pixels match exact background (`0` square corners).
  - Hub HWND rect `(685, 10, 1235, 560)`, `centerDiffX = 0.0 px`, `rgnType = 3`, `rgnBox = (0, 0, 549, 549)`.
  - Minimizing main window kept Notch `vis = True`; `8.00 s` idle CPU = **`0%`** across `16` logical cores.
- **Drag-Out to Explorer (`SHDoDragDrop`):** **unverified** by hand (path confinement is covered by 4 Rust unit tests; interactive pointer drag of a finished `.docx` into Explorer/Desktop and SHA-256 verification remain unverified until tested manually by the user).

## 7. Round 3 Fix Verification (`R3-P7-01`, `R3-P7-02`, `R3-P7-03`)

- **`R3-P7-01` (Single Hub focus ring):** `.island-cmd-row:focus-within` renders `2px solid var(--island-focus)` (`rowOutlineStyle: "solid"`, `rowOutlineWidth: "2px"`), while inner `<input>` renders `outlineStyle: "none"` (`0` double focus box). ([r3-hub-focus-dark.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/r3-hub-focus-dark.png))
- **`R3-P7-02` (`Settings -> Island` copy & preview height sync):** Settings copy derives `{NOTCH_SIZES.hub.w}×{hubTargetHeight(...)}` dynamically (`440×440`, `hasStale360: false`), and `Preview notch` invokes `window.open('#/notch', '_blank', 'width=440,height=440')`.
- **`R3-P7-03` (`#/inbox` @ `390×844` Dark & Light):** Coworker picker + model selector wrap cleanly above the handoff input (`metaBottom: 282 < inputTop: 289`, `inputWidth: 278px`), `docOverflowX: false`, and Daily brief title/meta align cleanly (`briefTitleH: 16`, `briefMetaH: 14`). ([r3-inbox-390-dark.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/r3-inbox-390-dark.png), [r3-inbox-390-light.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/r3-inbox-390-light.png))
