# Sovereign Island v2 + Addendum A Verification Report

- **Branch:** `feat/notch-v2-island`
- **Verification Harness:** [verify-notch-v2.mjs](file:///C:/maos-sovereign/scripts/verify-notch-v2.mjs) (standalone Node 22+ & headless Microsoft Edge CDP over isolated temp `--user-data-dir`, zero npm dependencies)
- **Diagnostics:** `consoleErrors: 0`, `pageErrors: 0`

## 1. Build & Unit Tests

| Gate | Command | Result | Observed Details |
| --- | --- | --- | --- |
| TypeScript + Vite production build | `npm --prefix C:\maos-sovereign\web-gui run build` | **PASS** | `tsc -b && vite build` transformed `128` modules cleanly in `5.68s` (exit `0`). |
| Pure state & model unit tests | `node --test C:\maos-sovereign\web-gui\src\ring\notchModel.test.mjs C:\maos-sovereign\web-gui\src\components\commandPaletteData.test.mjs C:\maos-sovereign\web-gui\src\code\editorModel.test.mjs` | **PASS** | `17/17` tests passing (`0` failed, `0` skipped, `258.77 ms`). |

## 2. End-to-End Suites (`E2E 1`–`E2E 5`)

| Suite | Scenario | Observed Result | Verified Request / UI Output |
| --- | --- | --- | --- |
| **E2E 1** | Approval `Ctrl+Enter` (`approval_required` SSE -> `Ctrl+Enter` -> `done`) | **PASS** | `POST /api/approvals/apr_e2e1` `{ "allow": true }`; Done pill text: `"Moved 3 invoice files cleanly."` |
| **E2E 2** | Live `token` stream + hover Peek + Markdown strip | **PASS** | `[data-testid="notch-stream-tail"]` rendered `"…cycle_time_s metrics and verified North region grew 14.2% quarter-over-quarter."` (`<= 82` chars, zero `**` or backticks); Done pill rendered `"Summary: Updated cycle_time_s and revenue brief ready."` (zero markdown, zero `/api/`, zero `POST `). |
| **E2E 3** | Inline question quick-reply (`card_kind: 'question'`) with pending approval isolation | **PASS** | `POST /api/inbox/inb_q_1/resolve` `{ "action": "answer", "answer": "Archive 2026" }`; `approvalCallsCount: 0`; `[data-testid="notch-approval-card"]` remained mounted (`approvalStillPresent: true`). |
| **E2E 4** | Hub `<100ms` click-to-paint + `'rout'` ranking + `'@Analyst summarize Downloads'` handoff | **PASS** | Click-to-paint latency: **`35.7 ms`** (`< 100 ms`); typing `'rout'` ranked `"Routines Alt+2"` first; pressing `Enter` on `'@Analyst summarize Downloads'` triggered `POST /api/ring/runs` `{ "prompt": "summarize Downloads", "bot_id": "analyst", "client": "gui" }`. |
| **E2E 5** | Drag-and-drop file onto Island starts run with attachment | **PASS** | Dropping `weekly_report.csv` attached `[weekly_report.csv]` and opened Hub; submitting `'Summarize attached CSV'` triggered `POST /api/ring/runs` `{ "prompt": "Ask: Summarize attached CSV [weekly_report.csv]", "bot_id": "lead", "client": "gui" }`. |

## 3. Legibility & WCAG Contrast Audit (`>= 4.5:1`)

| Case | Backdrop Attribute | Measured Contrast | Pass (`>= 4.5:1`) | Screenshot |
| --- | --- | --- | --- | --- |
| Solid white wallpaper (`rgb(255,255,255)`) + Win32 DWM acrylic tint (`Color(10,10,12,140)`) | `acrylic` | **`9.72 : 1`** | **PASS** | [legibility-white-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-white-bg.png) |
| Busy geometric wallpaper (white / teal / amber stripes) + Win32 DWM acrylic tint | `acrylic` | **`9.72 : 1`** | **PASS** | [legibility-busy-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-busy-bg.png) |
| Light app UI surface (`#f8fafc` -> `#e2e8f0`) + Win32 DWM acrylic tint | `acrylic` | **`9.75 : 1`** | **PASS** | [legibility-app-ui.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-app-ui.png) |
| Pure CSS fallback (`rgba(0,0,0,0.88)`) over solid white wallpaper (`rgb(255,255,255)`) | `solid` | **`14.08 : 1`** | **PASS** | [legibility-solid-fallback.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-solid-fallback.png) |

## 4. 60fps Morph Performance & Recording

- **Transition sequence sampled:** `working` -> `peek` -> `hub` -> `idle` -> `done`
- **Frames sampled (`requestAnimationFrame`):** `196` frames
- **Average frame delta:** `16.67 ms` (**`60.0 fps`**)
- **p95 frame delta:** `16.70 ms`
- **Worst frame delta:** `16.80 ms`
- **Animated GIF:** [notch-v2-morphs.gif](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/notch-v2-morphs.gif) (`36,457` bytes)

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
| `hub` (`440×360`) | [state-hub-dark-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-dark-100dpi.png) | [state-hub-light-100dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-light-100dpi.png) | [state-hub-dark-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-dark-150dpi.png) | [state-hub-light-150dpi.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/state-hub-light-150dpi.png) |

### Legibility & Morph Recording (`5` files)
- [legibility-white-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-white-bg.png)
- [legibility-busy-bg.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-busy-bg.png)
- [legibility-app-ui.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-app-ui.png)
- [legibility-solid-fallback.png](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/legibility-solid-fallback.png)
- [notch-v2-morphs.gif](file:///C:/maos-sovereign/docs/qa/notch-v2/shots/notch-v2-morphs.gif)
