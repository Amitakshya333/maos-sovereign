# Code Workspace v2 Acceptance Report

- **Repository:** `C:\maos-sovereign` (`main`)
- **Harness:** [verify-code-v2.mjs](file:///C:/maos-sovereign/scripts/verify-code-v2.mjs) (zero npm deps, Node, headless Microsoft Edge CDP against built `web-gui/dist` + mocked `/api/code/*`, `/api/approvals/*`, and `/api/models` endpoints)

## 1. Automated Gate Summary

| Gate | Command | Result | Observed Details |
|---|---|---|---|
| Production build & lazy split | `npm --prefix C:\maos-sovereign\web-gui run build` | PASS (`0`) | `131 modules transformed`, built in `3.15s`; lazy `CodeEditor-DTzLNqf6.js` `335.84 kB` (`gzip: 108.85 kB`), `CodeEditor-DeR_OXBg.css` `4.57 kB`; main `index-CszIcUAw.js` `790.38 kB` (`gzip: 222.91 kB`) |
| Unit tests (all 4 suites) | `node --test C:\maos-sovereign\web-gui\src\code\codeWorkspaceModel.test.mjs C:\maos-sovereign\web-gui\src\code\editorModel.test.mjs C:\maos-sovereign\web-gui\src\components\commandPaletteData.test.mjs C:\maos-sovereign\web-gui\src\ring\notchModel.test.mjs` | PASS (`0`) | `27/27` passed (`0` failed, `0` skipped, `176.7526ms`) — includes `10/10` in `codeWorkspaceModel.test.mjs` (`getCodeResponsiveMode`, `mergeComposerContextFiles`, `formatCodeModelBadge`, `buildExplorerTree`) |
| Industry-word scan | `powershell -NoProfile -ExecutionPolicy Bypass -File C:\maos-sovereign\scripts\check-industry-words.ps1` | PASS (`0`) | Clean across `crates, bots, recipes, web-gui/src, desktop/src-tauri/src, connectors` |
| Zero hard-coded `#hex` check | `rg -n '#[0-9a-fA-F]{3,8}\b' C:\maos-sovereign\web-gui\src\code\` | PASS (`1` exit = `0` matches) | `ZERO_HEX_MATCHES` in `web-gui/src/code/` |
| E2E, Perf, Contrast & Responsive CDP | `node C:\maos-sovereign\scripts\verify-code-v2.mjs` | PASS (`0`) | `17/17` assertions passed, `21` screenshots captured (`16` theme/resolution IDE states + `5` responsive breakpoint states), `0` console errors, `0` rect overlaps across `1366/1024/760/390` |

## 2. E2E & Round 3 Acceptance Checks (`verify-code-v2.mjs`)

1. **Lazy `CodeEditor` chunk deferral:** Verified `CodeEditor-*.js` is not fetched while on empty state before opening a file; dynamically loads when opening a file (`CodeEditor-DTzLNqf6.js` + `CodeEditor-DeR_OXBg.css`).
2. **Folder open & Explorer collapsible tree:** Opening `C:\repo\maos-workspace` sets `repo_root` cleanly without path doubling; `buildExplorerTree` nests folders sorted A-Z ahead of files sorted A-Z (`src`, `web-gui`, `Cargo.toml`), verifies collapse/expand toggle, auto-expands matching branches on filter, and preserves `@` / `Pin` actions and active file highlight.
3. **Dark-theme syntax highlighting (`CodeEditor`):** Reconfigures a dark `HighlightStyle` `Compartment` against `rgb(15, 17, 21)` editor background; verified computed WCAG contrast ratios (`pub` `rgb(216,180,254)` `10.69:1`, `fn` `rgb(216,180,254)` `10.69:1`, `add` `rgb(147,197,253)` `10.48:1`, all `>= 4.5:1`).
4. **Search in files (`Ctrl+Shift+F`):** Literal query `HELLO_TOKEN` calls `GET /api/code/sessions/cs_1/search`, renders match results, and clicking jumps editor breadcrumb to `src/main.rs:3`.
5. **Edit + Save (`Ctrl+S`):** Editing in CodeMirror renders `[data-testid="code-editor-dirty-dot"]`; pressing `Ctrl+S` sends `PUT /api/code/sessions/cs_1/file` with matching `base_sha256` and clears the dirty indicator.
6. **Bottom Panel (`Ctrl+\``), Output & Problems:** Verified `[data-testid="code-bottom-panel"]` starts hidden, toggles via `Ctrl+\``, renders strictly under the editor column (`bottomPanel.right <= agentPanel.left + 1`), executes `cargo --version`, renders Output tab (`[data-testid="code-output-log"]`), parses `cargo check` diagnostic `error[E0308]` into Problems tab, and clicking the row jumps editor to `src/lib.rs:4`.
7. **Codex-grade `CodeComposer` (`Ctrl+L`):** Verified `/` slash command popover (`/clear` clears draft cleanly), `@main` chip insertion (`[data-testid="code-mention-chip-main.rs"]`), `Shift+Enter` adds a newline without submitting, and `Enter` sends `@src/main.rs explain` with context attached and renders grouped collapsible tool step `Read 3 files`.
8. **Inline Diff, Approval (`POST /api/approvals/{id}`), Reload, Undo & `>5,000`-line guard:** Verified `CodeDiffView` (`[data-testid="code-diff-apr_diff_1"]`) renders inline, clicking `Accept` sends `{ allow: true }`, clean file content (`v2_ready`) reloads via SSE `code.edit.applied`, CodeMirror `Ctrl+Z` undo reverts an in-editor edit cleanly, and `src/huge_5001.rs` (`5,005` lines) renders `[data-testid="code-diff-too-large"]`.
9. **Keyboard Shortcuts Modal (`?`):** Clicking `[data-testid="code-help-btn"]` opens `[data-testid="code-shortcuts-modal"]` documenting all `10` shortcuts.
10. **R3-P5-03 Single-source model text:** Header `[data-testid="code-header-model-badge"]` and Status Bar `[data-testid="code-status-model"]` read the exact same `formatCodeModelBadge` string in both Auto mode (`Auto · Qwen Coder 7B`) and explicit model mode (`Qwen Coder 7B`), and synchronize cleanly back to Auto.
11. **R3-P5-02 One merged pill per file:** Pinning and `@`-mentioning `src/main.rs` merges into a single `.code-ctx-pill.is-pinned` (`data-testid="code-mention-chip-main.rs"`) with pin icon, and removing clears both states cleanly.
12. **R3-P5-01 Responsive 4-tier layout & rect intersection audit:** Verified `desktop` (`1366x768`), `agent-drawer` (`1024x768`, slide-over drawer via Header toggle / `Ctrl+L`, closed via scrim / `Esc`), `single-pane` (`760x720` and `390x844` with `Explorer | Editor | Agent` tabs and full-width bottom terminal strictly under the active pane), `0` docked rect overlap, `docOverflowX = 0`, and sticky `.code-status-bar` completely within viewport height at all 4 widths.

## 3. Performance, Contrast & Responsive Measurements

| Metric | Observed | Threshold | Result |
|---|---|---|---|
| Switch side panel: Search | `2.0 ms` | `< 50 ms` | PASS |
| Switch side panel: History | `3.3 ms` | `< 50 ms` | PASS |
| Switch side panel: Explorer | `4.7 ms` | `< 50 ms` | PASS |
| Switch bottom panel: Problems | `6.2 ms` | `< 50 ms` | PASS |
| Open `2,050`-line file (`src/big_file.rs`) | `51.6 ms` | `< 300 ms` | PASS |
| Layout shift on `Ctrl+B` / `Ctrl+J` toggles | `CLS = 0` (`0 px` chrome shift) | `0` | PASS |
| Dark syntax contrast (`pub`/`fn`/`add` vs `rgb(15,17,21)`) | `10.48–10.69 : 1` | `>= 4.5 : 1` | PASS |
| Browser console/page errors | `0` | `0` | PASS |

| Viewport | `data-responsive` | `docOverflowX` | `statusInViewport` | Docked Overlaps | Bottom Panel Width |
|---|---|---|---|---|---|
| `1366x768` | `desktop` | `0` | `true` (`top: 744, bottom: 768`) | `0` | `—` |
| `1024x768` | `agent-drawer` | `0` | `true` (`top: 744, bottom: 768`) | `0` | `—` (drawer verified open/close) |
| `760x720` | `single-pane` | `0` | `true` (`top: 656, bottom: 680`) | `0` | `760px` (`height: 210px`) |
| `390x844` | `single-pane` | `0` | `true` (`top: 780, bottom: 804`) | `0` | `390px` (`height: 210px`) |

## 4. Screenshots Captured (`docs/qa/code-v2/shots/`)

- Empty states & active sessions (`{dark,light}.{1920x1080,1366x768}`): `empty-no-folder`, `empty-folder-no-file`, `terminal-open`, `active-diff` (`16` PNGs).
- Responsive breakpoint captures: `responsive-1366x768.png`, `responsive-1024x768.png`, `responsive-1024x768-drawer.png`, `responsive-760x720.png`, `responsive-390x844.png` (`5` PNGs).
