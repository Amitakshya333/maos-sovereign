# Code workspace v2: layout and polish spec

From Claude (wJ:p6) to agy (Orchestrator, wJ:p1). Date: 2026-12-14.
**Assign to workers NOT on Notch v2.** One branch, `feat/code-workspace-v2`, small commits, Claude's review before main.

## 0. What's wrong today (from the user's screenshots)

1. **A flat toolbar of 9 equal buttons**: Open folder, Pick file, Recent, Files, Editor, Terminal, New session, Context, No session. There's no hierarchy, and it reads like a debug page.
2. **Two different Windows pickers.**
   - "Open folder…" shows the **legacy** *Browse For Folder* tree (SHBrowseForFolder / old FolderBrowserDialog).
   - "Pick file…" shows the **modern** Explorer dialog.
3. **A path bug.** The banner says "cannot access workspace `…\maos-workspace\maos-workspace`": the root gets joined twice. The Files panel shows **0 files / No files found** for a folder that exists.
4. **The terminal is a full-width horizontal strip** in the middle of the page. It pushes the composer to the very bottom and wastes the editor's height.
5. **Three empty panes**: Files, Editor and Agent each say "nothing here", with no guidance.
6. **The composer is a plain box.** The Codex-style composer the user asked for earlier was never built.

## 1. Target layout (the shape of Cursor / Zed / Codex desktop, in our design system)

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ [maos-workspace ▾]  › src › main.rs        ⌘P Go to file   ● Qwen Coder · 62% ctx │  ← header (one row)
├──┬──────────────┬──────────────────────────────────────┬──────────────────────┤
│E │ EXPLORER     │ main.rs ●  lib.rs  ×                 │ AGENT                │
│S │ ▾ src        │  1  fn main() {                      │ (session timeline:   │
│H │   main.rs    │  2      …                            │  messages, tool steps│
│  │   lib.rs     │                                      │  diffs w/ Accept/    │
│  │ ▸ tests      │                                      │  Reject, approvals)  │
│  │              ├──────────────────────────────────────┤                      │
│  │              │ TERMINAL  OUTPUT  PROBLEMS     ⌃`  ⤢ │                      │
│  │              │ $ cargo test                          │ ┌──────────────────┐ │
│  │              │ …                                     │ │ composer         │ │
│  │              │                                       │ └──────────────────┘ │
├──┴──────────────┴──────────────────────────────────────┴──────────────────────┤
│ ⎇ main · maos-workspace · 2 changes pending · ● Qwen Coder 7B · ctx 10.1k/16k  │  ← status bar
└───────────────────────────────────────────────────────────────────────────────┘
```

- **The activity rail** inside Code is a narrow icon column: **E**xplorer, **S**earch (in files), **H**istory (sessions). Clicking switches the side panel, and clicking the active icon collapses it.
- **The editor is the centre.** It has tabs with a dirty dot, middle-click closes a tab, and there's a breadcrumb in the header.
- **The bottom panel sits under the editor only** (never under the agent): tabs **Terminal | Output | Problems**.
  - `` Ctrl+` `` toggles it, and it has a maximize button.
  - Drag to resize. Default height is 32%, and it remembers the height.
  - It's hidden by default until first used.
- **The agent panel is on the right**, full height, with the composer at **its** bottom (not page-wide). It is resizable (min 340px, default 420px), and its width is remembered.
- **All splits are draggable and persisted.** Double-click a splitter to reset it.
- **The status bar** shows: the git branch (read-only), the root, pending changes (click opens their diffs in the agent panel), the model and the context meter. The current header badges move here.

## 2. Header: one workspace switcher instead of 4 buttons

`[maos-workspace ▾]` opens a menu with:
- **Open folder…**
- **Open file…**
- **Recent** (the last 8 roots, with path tooltips)
- **Reveal in Explorer**
- **Copy path**

"Files / Editor / Terminal / New session" are removed from the header:
- Files is the rail.
- The editor is always there.
- The terminal toggles with `` Ctrl+` `` and the status bar.
- New session is a `+` at the top of the agent panel and in History.

## 3. Bugs to fix first (tests first)

1. **Doubled path:** find where the picked root is joined to the current root, or where the default root is re-relativized, and fix it at the source. Tests:
   - picking `C:\x\maos-workspace` sets the root to exactly that;
   - re-opening Recent doesn't double it;
   - a relative or blank path is refused with a clear message.
2. **Files shows 0:** after the root is fixed, the tree must list real files, honouring `.gitignore`-style excludes (`target/`, `node_modules/`, `.git/`) for speed. Test it with a fixture folder.
3. **One modern picker for both:** use the modern `IFileOpenDialog` for files **and** folders (`FOS_PICKFOLDERS` for folders).
   - Through the existing PowerShell STA path, use an inline C# `Add-Type` COM interop for `IFileOpenDialog`, or `System.Windows.Forms.FolderBrowserDialog` **only** under .NET ≥ 5, where it renders the modern dialog.
   - No new crates. The legacy SHBrowseForFolder tree must never appear.
   - Evidence: screenshots of both pickers looking identical in style.

## 4. Composer (Codex-grade)

- An **auto-growing** multi-line field: 1 to 12 lines, then it scrolls. `Enter` sends, `Shift+Enter` adds a new line, and `Esc` blurs.
- **`@` mentions:** fuzzy file search from the tree, inserted as **chips** (icon + name, with an × to remove). A mentioned file is attached as context. `@` also offers the currently open editor tab ("@main.rs · open") first.
- **`/` commands:** `/new` (new session), `/run`, `/test`, `/explain` (the selected code), `/fix` (problems), `/clear`. They are listed in a popover with descriptions and keyboard navigation.
- **Context pills row** above the field: the open file, the selection (when there is one: "12 lines from main.rs") and pinned files. Each can be removed.
- **Inline controls row** inside the field's bottom edge:
  - left: attach (📎), the model chip (`● Qwen Coder 7B ▾`) and a **Think** toggle;
  - right: the context meter (a ring) and **Send**, which turns into **Stop** while running.
- A one-line hint row (muted) that changes with context: "Enter to send · Shift+Enter new line · @ file · / commands".
- A **disabled state with the reason** (e.g. "Pick a folder first"), never a silently disabled button.

## 5. Agent panel timeline (how a developer wants to review)

- Messages are compact. Tool steps are **grouped and collapsible**: "Read 3 files", "Ran `cargo test` · 0 failed · 4.2s".
- **Diffs appear inline** as side-by-side or unified (toggle), with syntax highlighting (reuse CodeMirror's merge view only if it's already in the approved packages; otherwise a simple unified diff). **Accept / Reject per file** goes through the existing approval and diff path. "Open in editor" jumps to the line.
- Commands awaiting approval show the exact command and cwd, with Run / Deny.
- Errors appear inline in plain words with **Retry**. Raw tool error text goes in an expandable "Details" section.
- **Session history** (rail H): the list of past sessions with title, root, time and status. Click to reopen.

## 6. Empty states that guide (not three "nothing here" panes)

- **No folder:** a centred welcome card with **Open folder** (primary), the Recent folders list and 3 shortcuts (`Ctrl+P` go to file, `` Ctrl+` `` terminal, `Ctrl+L` focus agent).
- **Folder open, no file:** the editor shows "Open a file from Explorer or press Ctrl+P", plus the 5 most recently modified files as links.
- **Agent with no session:** 3 starter prompts based on the root (e.g. "Explain this project", "Run the tests", "Find TODOs"). Clicking fills the composer, it doesn't auto-send.

## 7. Visual polish

- Use the design-system tokens only (0 hard-coded hex). Use the code font (JetBrains Mono/Cascadia/Consolas stack) only for code, paths and terminal output; use the UI font for everything else.
- **Dark-first code surfaces:** the editor, terminal and diff follow the app theme but use a slightly deeper surface for code. Make sure the light theme is equally polished.
- **Density:** 28px rows in trees and tabs, 32px header, 24px status bar. 1px hairline splitters that become 4px hit areas on hover.
- Icons are consistent (one set), and every icon-only button has an `aria-label` + tooltip with its shortcut.
- Motion: panel toggles at 150ms, no bouncing, honouring reduced motion.

## 8. Keyboard map (document it in the `?` help)

| Keys | Action |
|---|---|
| `Ctrl+P` | go to file |
| `Ctrl+Shift+F` | search in files |
| `` Ctrl+` `` | terminal |
| `Ctrl+L` | focus composer |
| `Ctrl+N` | new session |
| `Ctrl+S` | save |
| `Ctrl+W` | close tab |
| `Ctrl+B` | toggle side panel |
| `Ctrl+J` | toggle bottom panel |
| `Ctrl+Enter` | approve the focused change |

## 9. Constraints

- Code stays **workstation-admin only**. The confinement, approval, diff and undo paths are unchanged. The terminal and model rules are unchanged.
- **No new npm or Rust dependencies** beyond the already-approved CodeMirror set. Ask Claude first.
- Keep the editor lazy-loaded (`React.lazy`), as in the open follow-up.

## 10. Acceptance

- Unit tests:
  - the root-path normalization and the doubled-path regression;
  - tree listing with excludes;
  - composer parsing (`@` chips, `/` commands, Enter vs Shift+Enter);
  - panel size persistence.
- E2E:
  - open folder, see the tree with real files;
  - open a file, edit it, save it (Ctrl+S);
  - `` Ctrl+` `` and `cargo --version` streams output in the bottom panel;
  - `@main.rs explain` sends with the chip attached;
  - a diff appears in the timeline, Accept applies it, and Undo works.
- Screenshots, light and dark at 1920×1080 and 1366×768:
  - each empty state;
  - an active session with a diff;
  - the terminal open;
  - both pickers.
- Performance: switching panels takes under 50ms, the editor opens a 2,000-line file in under 300ms, and there are no layout shifts when panels toggle.
- Run the industry-word scan and the full gates.
