# Code Workspace v2 Acceptance Report

- **Worktree:** `C:\maos-sovereign-wt\code-v2`
- **Branch:** `feat/code-workspace-v2`
- **Harness:** [verify-code-v2.mjs](file:///C:/maos-sovereign-wt/code-v2/scripts/verify-code-v2.mjs) (zero npm deps, Node `24.11.0`, headless Microsoft Edge CDP against built `web-gui/dist` + mocked `/api/code/*`, `/api/approvals/*`, and `/api/models` SSE endpoints)

## 1. Automated Gate Summary

| Gate | Command | Result | Observed Details |
|---|---|---|---|
| Production build & lazy split | `npm --prefix C:\maos-sovereign-wt\code-v2\web-gui run build` | PASS (`0`) | `130 modules transformed`, built in `4.90s`; lazy `CodeEditor-DnVLTyTZ.js` `334.66 kB` (`gzip: 108.42 kB`), `CodeEditor-CjBTpfoE.css` `4.41 kB`; main `index-Ci29RXwm.js` `742.78 kB` (`gzip: 208.95 kB`) |
| Unit tests | `node --test C:\maos-sovereign-wt\code-v2\web-gui\src\code\editorModel.test.mjs C:\maos-sovereign-wt\code-v2\web-gui\src\code\codeWorkspaceModel.test.mjs` | PASS (`0`) | `10/10` passed (`0` failed, `0` skipped, `240.31ms`) |
| Industry-word scan | `powershell -NoProfile -ExecutionPolicy Bypass -File C:\maos-sovereign-wt\code-v2\scripts\check-industry-words.ps1` | PASS (`0`) | Clean across `crates, bots, recipes, web-gui/src, desktop/src-tauri/src, connectors` |
| Zero hard-coded `#hex` check | `rg -n '#[0-9a-fA-F]{3,8}\b' C:\maos-sovereign-wt\code-v2\web-gui\src\code\code.css` | PASS (`1` exit = `0` matches) | `0` hex color literals in `code.css` |
| E2E, Perf & Visual CDP | `node C:\maos-sovereign-wt\code-v2\scripts\verify-code-v2.mjs` | PASS (`0`) | `11/11` E2E/Perf assertions passed, `16` screenshots captured, `0` console errors |

## 2. E2E Acceptance Checks (`verify-code-v2.mjs`)

1. **Lazy `CodeEditor` chunk deferral:** Verified `CodeEditor-*.js` is not fetched while on empty state before opening a file; dynamically loads when opening a file (`CodeEditor-DnVLTyTZ.js` + `CodeEditor-CjBTpfoE.css`).
2. **Folder open & Explorer tree:** Opening `C:\repo\maos-workspace` sets `repo_root` cleanly without path doubling (`maos-workspace\maos-workspace` guard asserted) and populates real workspace files (`src/main.rs`, `src/lib.rs`, `Cargo.toml`, `web-gui/App.tsx`, `src/big_file.rs`, `src/huge_5001.rs`).
3. **Search in files (`Ctrl+Shift+F`):** Literal query `HELLO_TOKEN` calls `GET /api/code/sessions/cs_1/search`, renders match results, and clicking jumps editor breadcrumb to `src/main.rs:3`.
4. **Edit + Save (`Ctrl+S`):** Editing in CodeMirror renders `[data-testid="code-editor-dirty-dot"]`; pressing `Ctrl+S` sends `PUT /api/code/sessions/cs_1/file` with matching `base_sha256` and clears the dirty indicator.
5. **Bottom Panel (`Ctrl+\``), Output & Problems:** Verified `[data-testid="code-bottom-panel"]` starts hidden, toggles via `Ctrl+\``, renders strictly under the editor column (`bottomPanel.right <= agentPanel.left + 1`), executes `cargo --version` (`cargo 1.84.0 (mock build)`), renders Output tab (`[data-testid="code-output-log"]`), parses `cargo check` diagnostic `error[E0308]` into Problems tab, and clicking the row jumps editor to `src/lib.rs:4`.
6. **Codex-grade `CodeComposer` (`Ctrl+L`):** Verified `/` slash command popover (`/clear` clears draft cleanly), `@main` chip insertion (`[data-testid="code-mention-chip-main.rs"]`), `Shift+Enter` adds a newline without submitting, and `Enter` sends `@src/main.rs explain` with context attached and renders grouped collapsible tool step `Read 3 files`.
7. **Inline Diff, Approval (`POST /api/approvals/{id}`), Reload, Undo & `>5,000`-line guard:** Verified `CodeDiffView` (`[data-testid="code-diff-apr_diff_1"]`) renders inline, clicking `Accept` sends `{ allow: true }`, clean file content (`v2_ready`) reloads via SSE `code.edit.applied`, CodeMirror `Ctrl+Z` undo reverts an in-editor edit cleanly, and `src/huge_5001.rs` (`5,005` lines) renders the `[data-testid="code-diff-too-large"]` card (`Diff too large — open in editor`).
8. **Keyboard Shortcuts Modal (`?`):** Clicking `[data-testid="code-help-btn"]` opens `[data-testid="code-shortcuts-modal"]` documenting all `10` shortcuts (`Ctrl+P` .. `Ctrl+Enter`).

## 3. Performance & Stability Measurements

| Metric | Observed | Threshold | Result |
|---|---|---|---|
| Switch side panel: Search | `4.8 ms` | `< 50 ms` | PASS |
| Switch side panel: History | `5.8 ms` | `< 50 ms` | PASS |
| Switch side panel: Explorer | `3.5 ms` | `< 50 ms` | PASS |
| Switch bottom panel: Problems | `4.1 ms` | `< 50 ms` | PASS |
| Open `2,050`-line file (`src/big_file.rs`) | `58.5 ms` | `< 300 ms` | PASS |
| Layout shift on `Ctrl+B` / `Ctrl+J` toggles | `CLS = 0` (`0 px` chrome shift) | `0` | PASS |
| Browser console/page errors | `0` | `0` | PASS |

## 4. Screenshots Captured (`docs/qa/code-v2/shots/`)

All 16 screenshots captured at `1920x1080` and `1366x768` in both `dark` and `light` themes:
- No folder empty state: `empty-no-folder.{dark,light}.{1920x1080,1366x768}.png`
- Folder open, no file / agent empty starter prompts: `empty-folder-no-file.{dark,light}.{1920x1080,1366x768}.png`
- Bottom terminal open (`cargo --version`): `terminal-open.{dark,light}.{1920x1080,1366x768}.png`
- Active session with inline diff (`CodeDiffView`) & parsed Problem: `active-diff.{dark,light}.{1920x1080,1366x768}.png`
