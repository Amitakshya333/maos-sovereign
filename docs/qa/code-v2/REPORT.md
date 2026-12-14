# Code Workspace v2 Acceptance Report

- **Repository:** `C:\maos-sovereign` (`main`)
- **Harness:** [verify-code-v2.mjs](file:///C:/maos-sovereign/scripts/verify-code-v2.mjs) (zero npm deps, Node `24.11.0`, headless Microsoft Edge CDP against built `web-gui/dist` + mocked `/api/code/*`, `/api/approvals/*`, and `/api/models` SSE endpoints)

## 1. Automated Gate Summary

| Gate | Command | Result | Observed Details |
|---|---|---|---|
| Production build & lazy split | `npm --prefix C:\maos-sovereign\web-gui run build` | PASS (`0`) | `131 modules transformed`, built in `2.77s`; lazy `CodeEditor-Cnsyi6lZ.js` `335.84 kB` (`gzip: 108.85 kB`), `CodeEditor-DeR_OXBg.css` `4.57 kB`; main `index-kdTDOon1.js` `785.96 kB` (`gzip: 221.51 kB`) |
| Unit tests (combined Code + Notch) | `node --test C:\maos-sovereign\web-gui\src\code\codeWorkspaceModel.test.mjs C:\maos-sovereign\web-gui\src\code\editorModel.test.mjs C:\maos-sovereign\web-gui\src\components\commandPaletteData.test.mjs C:\maos-sovereign\web-gui\src\ring\notchModel.test.mjs` | PASS (`0`) | `24/24` passed (`0` failed, `0` skipped, `153.18ms`) |
| Workspace + desktop Clippy | `cargo clippy --workspace` & `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` (`-j 2 --offline --locked`) | PASS (`0`) | Zero warnings across all crates and Tauri targets (`Cargo.toml` / `Cargo.lock` untouched) |
| Backend & desktop Rust tests | `cargo test --manifest-path desktop/src-tauri/Cargo.toml` + `sovereign-agent --lib` + `code_api_tests` + `code_redteam` | PASS (`0`) | `48/48` desktop, `50/50` `sovereign-agent`, `17/17` `code_api_tests`, `7/7` `code_redteam` |
| Industry-word scan | `powershell -NoProfile -ExecutionPolicy Bypass -File C:\maos-sovereign\scripts\check-industry-words.ps1` | PASS (`0`) | Clean across `crates, bots, recipes, web-gui/src, desktop/src-tauri/src, connectors` |
| Zero hard-coded `#hex` check | `rg -n '#[0-9a-fA-F]{3,8}\b' C:\maos-sovereign\web-gui\src\code\` | PASS (`1` exit = `0` matches) | `0` hex color literals in `web-gui/src/code/` |
| E2E, Perf & Visual CDP | `node C:\maos-sovereign\scripts\verify-code-v2.mjs` | PASS (`0`) | `13/13` E2E/Perf assertions passed (incl. collapsible Explorer tree + dark syntax contrast `10.48–10.69:1`), `16` IDE screenshots + `2` native picker screenshots captured, `0` console errors |

## 2. E2E Acceptance Checks (`verify-code-v2.mjs`)

1. **Lazy `CodeEditor` chunk deferral:** Verified `CodeEditor-*.js` is not fetched while on empty state before opening a file; dynamically loads when opening a file (`CodeEditor-Cnsyi6lZ.js` + `CodeEditor-DeR_OXBg.css`).
2. **Folder open & Explorer collapsible tree:** Opening `C:\repo\maos-workspace` sets `repo_root` cleanly without path doubling (`maos-workspace\maos-workspace` guard asserted); `buildExplorerTree` nests folders ahead of files sorted A-Z (`▾ src`, `▾ web-gui`, `Cargo.toml`), verifies collapse/expand toggle, auto-expands matching branches on filter, and preserves `@` / `Pin` actions and active file highlight.
3. **Dark-theme syntax highlighting (`CodeEditor`):** Reconfigures a dark `HighlightStyle` `Compartment` against `rgb(15, 17, 21)` editor background; verified computed WCAG contrast ratios (`pub` `rgb(216,180,254)` `10.69:1`, `fn` `rgb(216,180,254)` `10.69:1`, `add` `rgb(147,197,253)` `10.48:1`, all `>= 4.5:1`).
4. **Search in files (`Ctrl+Shift+F`):** Literal query `HELLO_TOKEN` calls `GET /api/code/sessions/cs_1/search`, renders match results, and clicking jumps editor breadcrumb to `src/main.rs:3`.
5. **Edit + Save (`Ctrl+S`):** Editing in CodeMirror renders `[data-testid="code-editor-dirty-dot"]`; pressing `Ctrl+S` sends `PUT /api/code/sessions/cs_1/file` with matching `base_sha256` and clears the dirty indicator.
6. **Bottom Panel (`Ctrl+\``), Output & Problems:** Verified `[data-testid="code-bottom-panel"]` starts hidden, toggles via `Ctrl+\``, renders strictly under the editor column (`bottomPanel.right <= agentPanel.left + 1`), executes `cargo --version` (`cargo 1.84.0 (mock build)`), renders Output tab (`[data-testid="code-output-log"]`), parses `cargo check` diagnostic `error[E0308]` into Problems tab, and clicking the row jumps editor to `src/lib.rs:4`.
7. **Codex-grade `CodeComposer` (`Ctrl+L`):** Verified `/` slash command popover (`/clear` clears draft cleanly), `@main` chip insertion (`[data-testid="code-mention-chip-main.rs"]`), `Shift+Enter` adds a newline without submitting, and `Enter` sends `@src/main.rs explain` with context attached and renders grouped collapsible tool step `Read 3 files`.
8. **Inline Diff, Approval (`POST /api/approvals/{id}`), Reload, Undo & `>5,000`-line guard:** Verified `CodeDiffView` (`[data-testid="code-diff-apr_diff_1"]`) renders inline, clicking `Accept` sends `{ allow: true }`, clean file content (`v2_ready`) reloads via SSE `code.edit.applied`, CodeMirror `Ctrl+Z` undo reverts an in-editor edit cleanly, and `src/huge_5001.rs` (`5,005` lines) renders the `[data-testid="code-diff-too-large"]` card (`Diff too large — open in editor`).
9. **Keyboard Shortcuts Modal (`?`):** Clicking `[data-testid="code-help-btn"]` opens `[data-testid="code-shortcuts-modal"]` documenting all `10` shortcuts (`Ctrl+P` .. `Ctrl+Enter`).

## 3. Performance & Stability Measurements

| Metric | Observed | Threshold | Result |
|---|---|---|---|
| Switch side panel: Search | `2.7 ms` | `< 50 ms` | PASS |
| Switch side panel: History | `6.0 ms` | `< 50 ms` | PASS |
| Switch side panel: Explorer | `5.5 ms` | `< 50 ms` | PASS |
| Switch bottom panel: Problems | `6.2 ms` | `< 50 ms` | PASS |
| Open `2,050`-line file (`src/big_file.rs`) | `43.0 ms` | `< 300 ms` | PASS |
| Layout shift on `Ctrl+B` / `Ctrl+J` toggles | `CLS = 0` (`0 px` chrome shift) | `0` | PASS |
| Dark syntax contrast (`pub`/`fn`/`add` vs `rgb(15,17,21)`) | `10.48–10.69 : 1` | `>= 4.5 : 1` | PASS |
| Browser console/page errors | `0` | `0` | PASS |

## 4. Screenshots Captured (`docs/qa/code-v2/shots/`)

All 16 IDE screenshots captured at `1920x1080` and `1366x768` in both `dark` and `light` themes plus both modern Windows 11 `IFileOpenDialog` pickers:
- No folder empty state: `empty-no-folder.{dark,light}.{1920x1080,1366x768}.png`
- Folder open, no file / agent empty starter prompts: `empty-folder-no-file.{dark,light}.{1920x1080,1366x768}.png`
- Bottom terminal open (`cargo --version`): `terminal-open.{dark,light}.{1920x1080,1366x768}.png`
- Active session with inline diff (`CodeDiffView`) & parsed Problem: `active-diff.{dark,light}.{1920x1080,1366x768}.png`
- Modern `IFileOpenDialog` pickers (`960×600`, STA C# COM interop): `picker-folder-modern.png` (`Select Folder` via `FOS_PICKFOLDERS`), `picker-file-modern.png` (`Open` file dialog)
