# Web Council Round 2 Cross-Verification — Seat 4 (`p7`)

- **Target:** `http://127.0.0.1:17342` (isolated QA daemon; read-only verification, zero source edits)
- **Date:** 2026-12-14
- **Summary Counts:** `P0: 0` · `P1: 0` · `P2: 0` (All assigned Round 2 fixes **PASS**)

## 1. Targeted Fix Verification

| Bug ID | Route / Scope | Observed Verification Result | Status | Evidence |
| --- | --- | --- | --- | --- |
| `R2-S3-01` | `#/inbox` (`Done` vs `Waiting`) | `DONE · 1` row renders `["Open"]` only (no `Dismiss`) in both Dark & Light themes; all 4 rows under `WAITING · 4` retain `["Open", "Dismiss"]`. (Note: current QA dataset has `Needs you · 0` and no FYI items.) | **PASS** | [reverify-inbox-done-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-inbox-done-dark.png) |
| `R2-P7-04` | `#/library` Preview scroll-into-view | Clicking `Preview` on row 1 (`artifacts_chain_check_docx_4de3998f.docx`) mounts `[data-testid="library-preview"]` cleanly inside the visible viewport across `1440x900` (`top: 766..900`), `760x720` (`top: 549..683`), and `390x844` (`top: 667..801`). *(Note: clicking the Grid card background outside `Preview` does not trigger preview; the `Preview` button is the active trigger.)* | **PASS** | [reverify-library-preview-1440-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-library-preview-1440-dark.png) |
| `R2-S3-06` | `#/settings` narrow nav (`760x720` & `390x844`) | `.cw-settings-nav` sets `flex-wrap: wrap` with `navOverflowX: false` and `docOverflowX: false`. All 18 section buttons wrap cleanly across 3 rows at `760x720` and 6 rows at `390x844` (Dark & Light) with `anyBtnClippedRight: false`; `Island` is visible and clickable at `x: 275..326`. | **PASS** | [reverify-settings-island-390x844-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-settings-island-390x844-dark.png) |
| `R2-S3-08` | `#/settings` -> `Island` checkbox gaps | `Enabled` and `Auto-hide` labels both compute `display: inline-flex; gap: 8px` (`measuredGapPx: 8` at `1440x900`, `760x720`, and `390x844`). | **PASS** | [reverify-settings-island-390x844-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-settings-island-390x844-dark.png) |
| `R2-P7-03` | `#/library` filter wrapping (`760x720` & `390x844`) | All 10 sidebar/coworker filter buttons (`All files`, `Recent`, `Not in a folder`, `Ring`, `Analyst`, `Specialist`, `Doc Writer`, `Monitor`, `Alice`, `Bob`) wrap cleanly onto 2 rows at `760x720` and 4 rows at `390x844` (Dark & Light) with `docOverflowX: false` and `anyFilterClippedRight: false`. | **PASS** | [reverify-library-390x844-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-library-390x844-dark.png) |
| `R2-P7-08` | `#/chat` persona buttons wrap | `.p5-chat-persona-options` uses `flex-wrap: wrap; overflow-x: visible` (`scrollWidth === clientWidth`: `254px` @ `1440x900`, `294px` @ `760x720` & `390x844`), wrapping across 2 rows with `anyCroppedInWrap: false` and `anyCroppedInViewport: false`. *(Note: `/api/bots` returns 5 personas in this QA daemon — `Ring Lead`, `Analyst`, `Specialist`, `Doc Writer`, `Monitor` — rather than 8; all 5 wrap without clipping.)* | **PASS** | [reverify-chat-personas-real-390x844-dark.png](file:///C:/maos-sovereign/docs/qa/round-2/shots/p7/reverify-chat-personas-real-390x844-dark.png) |

## 2. `verify-ui-enterprise.mjs` Smoke Gate

Command run against `http://127.0.0.1:17342`:

```text
Flags: code.enabled=true (context_window=16384) ring=true
Views x themes: 18/18 PASS
TOKENS [dark]: NON_TOKEN_HEX_COUNT=0 inlineHex=0 MAX_CRISP_RADIUS_PX=10 radiusViolations=0 -> PASS
TOKENS [light]: NON_TOKEN_HEX_COUNT=0 inlineHex=0 MAX_CRISP_RADIUS_PX=10 radiusViolations=0 -> PASS
console.error/pageerror entries: 0 (required: 0)
Screenshots: C:\maos-sovereign\docs\qa\round-2\shots\p7\reverify-smoke
UI VERIFY PASS
```

- CDP diagnostics during targeted multi-viewport runs: `consoleErrors: 0`, `pageErrors: 0`, `failedRequests: 0`.
