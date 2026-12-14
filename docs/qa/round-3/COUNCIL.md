# Web Council Round 3 Synthesis (`main` `a237825`)

- **Live Target:** `http://127.0.0.1:7341/` (`sovereign.exe` release binary, isolated QA `MAOS_DATA_DIR`, `%LOCALAPPDATA%\MAOS-Sovereign` untouched) + `maos-sovereign-desktop.exe` (PID `39924`)
- **Seats:** `p5` ([Area A — Code Workspace v2](file:///C:/maos-sovereign/docs/qa/round-3/p5.md)), `p7` ([Area B — Sovereign Island / Notch v2 & Shared Chrome](file:///C:/maos-sovereign/docs/qa/round-3/p7.md))
- **Console / Page / Network Errors:** `0` console errors, `0` uncaught page exceptions, `0` HTTP `>= 400` responses across all tested routes (`[QA-PROBE]` tagged)

## Summary Counts
- **P0 (Crash / Data Loss / Leak):** `0`
- **P1 (Broken Feature / Layout):** `1` (`R3-P5-01`)
- **P2 (Wrong / Ugly):** `5` (`R3-P5-02`, `R3-P5-03`, `R3-P7-01`, `R3-P7-02`, `R3-P7-03`)
- **P3 (Polish):** `5` (`R3-P5-04`, `R3-P5-05`, `R3-P5-06`, `R3-P7-04`, `R3-P7-05`)

## Prioritized Fix Scope & Non-Overlapping Ownership

| ID | Sev | Route | Defect Summary | Proposed Fix | Owner |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `R3-P5-01` | **P1** | `#/code` (`760x720`) | `.code-agent-panel` overlaps `.cm-editor` and pushes `.code-status-bar` below `720px`. | Fix narrow (`<= 980px`) responsive grid/flex stacking in `code.css` so panels stack cleanly with scrollable pane height and keep `.code-status-bar` visible. | `p5` (`web-gui/src/code/`) |
| `R3-P5-02` | **P2** | `#/code` | Pin + `@` on same file adds two separate context chips (`pinned` + `@`). | Deduplicate `attachedPaths` / `pinned_file` pill rendering in `CodeView.tsx` / `CodeComposer.tsx` so pinned + attached shows once cleanly. | `p5` (`web-gui/src/code/`) |
| `R3-P5-03` | **P2** | `#/code` | Header shows `Ready` and Status Bar omits model label when `Auto` is selected cleanly. | Surface `Auto` (or active resident model name) in both Header badge and Status Bar (`CodeView.tsx`). | `p5` (`web-gui/src/code/`) |
| `R3-P7-01` | **P2** | `#/notch` | `.island-shell :focus-visible` draws inner focus box inside `.island-cmd-row` border. | Use `:focus-within` on `.island-cmd-row` (`outline: none` on the borderless inner input) in `notch.css`. | `p7` (`web-gui/src/ring/`) |
| `R3-P7-02` | **P2** | `#/settings` -> `Island` | Settings copy & `Preview notch` popup still specify `440x360` while Hub opens `440x440` (`80px` clipped in popup). | Update copy and `Preview notch` popup height in `SettingsView.tsx` to `440x440` (clamped to `availHeight - 24`). | `p7` (`web-gui/src/ring/`) |

*Note:* Remaining `P2` (`R3-P7-03` `#/inbox` `390px` header wrap) + `P3` items (`R3-P5-04..06`, `R3-P7-04..05`) can stay deferred (`<= 1 P2` left -> exits Web Council `< 0 P0, 0 P1, <= 3 P2` criteria cleanly) unless you want `R3-P7-03` included now (`InboxView.tsx` / `ring.css` touches only).

## User Manual Hand-Test List (Cannot Be Safely Faked Headlessly)
1. **Explorer Drag-Out (`SHDoDragDrop`):** Drag a finished artifact (e.g. `.docx`) chip from the Notch Done/Hub view onto the Windows Desktop/Explorer, verify copy completes without error and file opens / SHA-256 matches `data_dir/artifacts/`. (Marked **`unverified`** in `docs/qa/notch-v2/REPORT.md`; if OS drag fails, hide handle behind setting.)
2. **Interactive `IFileOpenDialog` Pickers:** Click `[workspace ▾] -> Open folder…` and `Pick file…` in `#/code` inside `maos-sovereign-desktop.exe`, select a real folder & file, confirm both open the modern Explorer dialog (`Select Folder` / `Open`), set the root cleanly without doubling, and refuse `C:\` / `%LOCALAPPDATA%\MAOS-Sovereign`.
3. **Global Hotkey (`Ctrl+Alt+Space`) & Minimize/Fullscreen:** Minimize main window (confirm Notch capsule stays centered top `0.0 px`), press `Ctrl+Alt+Space` from another app (confirm Hub opens `<100ms` without stealing permanent focus), play/F11 fullscreen video (confirm Notch auto-hides), and verify `Settings -> Sovereign Island` changes persist.
