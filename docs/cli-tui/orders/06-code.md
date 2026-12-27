# Order 06: Code

Files: `desk/rooms/code.rs`, `desk/pty.rs`, `tests/desk_code_tests.rs`; `crates/sovereign/Cargo.toml` gets `vt100 = "0.18.1"` and nothing else (commit `Cargo.lock` too). Port `code` and `codeLine`.
Compare with `--shot code` at 152x42, 100x30, 80x24.

## 1. Layout

| Width | Files (26) | Editor | Conversation |
|---|---|---|---|
| 124 and more, `F2` on | yes | yes | min(54, 36%) |
| 96 to 123, or `F2` off | no | yes | min(54, 36%) |
| under 96 | no | no | everything; the diff appears inside the conversation |

Height 34 and more: the terminal area takes 10 rows under the editor. Lower: `F6` opens it over the editor.

## 2. Start

`code_config()` returning `None` or disabled: `Code is turned off in sovereign.toml.`
Then `list_code_sessions`: the newest with `active == true`; none: `create_code_session(None)`. `/new` creates another one in the same folder and asks nothing. Header: folder name, then `on {git_branch}` when present, and `{n} changed` = files edited in this session.

## 3. Files

`list_code_files(session, None, Some(1))`; opening a folder loads its path with depth 1. Entries that end in `/` are folders. Folders first, then files, by name ignoring case. `truncated`: last line `More files than shown. ctrl p finds them.`
`M` in `warn` only for paths from `code.edit.applied` in this session, `A` in `ok` when the edit created the file.
Keys: only by mouse and `ctrl p`. The keyboard focus always stays in the composer, except `F6`.
`ctrl p`: the search overlay with files only. Load them once per session with depth 3 per top-level folder, at most 5,000 entries, in the background. A query with 3 or more characters also adds text matches from `search_code(session, query, false)`: `{path}:{line}`.

## 4. Editor area (reading, not editing)

- Tabs: the last 4 opened files. The file changed by the current card opens by itself.
- `get_code_file`: errors in plain words: over 2 MB `This file is too large to show here.`; not text `This is not a text file.`
- Line numbers, colours by `codeLine`. Use the word list of the prototype for `.rs`; for other languages only strings, numbers and comments (`//`, `#`, `/* */`, `<!-- -->` by extension). Tabs are 4 columns.
- Wheel, `pgup`, `pgdn` scroll when the composer is empty or the pointer is over the editor. `alt ↑ ↓` jump between changes.
- `ctrl e` opens the file at the current line in the user's editor: `$VISUAL`, else `$EDITOR`, else `notepad` on Windows, `nano` elsewhere. Only when `data.local`. Leave the alternate screen, run it, come back, read the file again. Split the variable with the same rules as a shell would only for quotes and spaces; start the program directly, never through a shell. Only a path inside `repo_root`.

**A waiting edit** (kind `Edit`): the editor shows the file with the change in it: old lines on `del_bg` with `−`, new lines on `add_bg` with `+`, and `+{a} −{b}` at the top right. Source: `args.diff_preview`: `--- path`, `+++ path (lines a..b)` or `(new file)`, then `- old` and `+ new` lines. Take the unchanged lines around it from `get_code_file`. If the preview ends in `...[truncated]`: show what is there, then `The change is longer than this preview.` in `warn`.

## 5. Conversation

Send: `stream_code_message(session, { prompt, model_id: data.model, enable_thinking: false })`, then `stream_code_events_supervised` for reconnects, from the last `seq`.

| Event | Shows |
|---|---|
| `code.user.message` | the user's message (skip it if already shown) |
| `code.turn.started` | shimmer `Working on it` |
| `code.message.delta` | text, with the fade |
| `code.tool.call` | a live step line |
| `code.tool.result` | the step line gets `✓` or `×`; right side below |
| `code.approval.required`, `.resolved` | the card; then `✓ Applied` / `– Skipped` |
| `code.edit.applied` | mark the file, reload it if open |
| `code.turn.completed` | remove the shimmer; status other than `completed`: `Stopped.` or `This did not work.` |
| `code.error` | the sentence, in `bad` |
| `code.pty.*` | to `pty.rs` |

Step lines, by `tool` in the event (these names use `_`; the approval's tool uses a dot): `code_read` `Read {path}`; `code_list` `Looked through {path}`, for `.` `Looked through the folder`; `code_search` `Searched the files` (the daemon never reports the search words); `code_edit` `Changed {path}`, with `create` `Created {path}`; `code_run` `Ran {argv joined}`; any other: `Used a tool`. `args_summary` is an object with these fields. Right side: for edits `+a −b`, for commands `passed` or `failed` by `ok`, otherwise nothing. Three or more reads in a row become `Read {n} files`.

**The daemon asks before it changes anything.** So the card is a question about the future. Differs from the prototype, which says `Keep` and `Undo`:

| Kind | Title | Note | Buttons |
|---|---|---|---|
| `Edit` | `Make this change?` | `{file} · +{a} −{b}` | `Apply ctrl y`, `Skip ctrl n` |
| `Command` | `Run this command?` | the command, in full, wrapped | `Run ctrl y`, `Skip ctrl n` |

More than one waiting: `1 of {n}` after the title; oldest first. `shown_card` is set only when the button row **and** the first line of the diff or the whole command are on screen. When the editor is hidden (under 96), the diff is drawn above the buttons, at most half the height, scrollable.
Approvals of a code session are not in the inbox list as `Edit` twice: `ask()` returns the approval id from `code.approval.required`; the same id is in `data.asks`.

- `ctrl x`: `cancel_code_session`.
- `409 turn_active` cannot be steered: keep the text and say `Wait for this to finish, or stop it with ctrl x.`
- `@file` inserts the path relative to the folder. It stays text; the model reads it with its tools.
- `/explain`: `Explain {open file}. Start with what it is for, then how it works.` `/test`: `Run this project's tests and tell me what fails.` `/fix`: `Find what is broken in the last test or build output and fix it.` No open file for `/explain`: `Open a file first with ctrl p.`
- `/run {command}`: writes the command and Enter into the terminal area and shows it. The user typed it, so it needs no card.
- Context percentage: leave it out; the daemon does not report it. Show the model name only.

## 6. Terminal area (`pty.rs`)

Tab `Terminal`. Do not build `Output` and `Problems`: nothing fills them.

- Created on the first `F6` or `/run`: `create_code_pty(session, { cols, rows, cwd: None })`. Keep it while the app runs; `close_code_pty` on quit.
- `501` (not Windows): `The terminal needs Windows for now.`
- Output: `code.pty.output { pty_id, data }` -> `vt100::Parser::new(rows, cols, 1000)`. Draw its screen cell by cell: character, bold, underline, reverse, colours (default colours -> `text2` on `side`; indexed 0 to 15 -> `faint bad ok warn info accent_text accent text2`, twice; 16 to 255 and RGB as they are). Never write output straight to the real terminal. Ignore title and clipboard sequences; the parser's callbacks stay unused.
- `F6` gives it the keyboard: border line in `accent`, hint `F6  back to the message`. Every key except `F6` goes to the program, including `ctrl c` and `esc`. While it has the keyboard, `ctrl y` and `ctrl n` do not decide (`decide` is not reached), and buttons can still be clicked.
- Keys to bytes: Enter `\r`, Backspace `0x7f`, Tab `\t`, Esc `0x1b`, arrows `ESC[A..D` or `ESC O A..D` in application mode, Home `ESC[H`, End `ESC[F`, PgUp `ESC[5~`, PgDn `ESC[6~`, Delete `ESC[3~`, ctrl+letter = letter & 0x1f. Paste: when the program asked for bracketed paste, wrap it, and remove `ESC[201~` from the text first.
- Resize: `resize_code_pty`, at most every 100 ms.
- `code.pty.exit`: `The terminal closed. F6 opens a new one.`

## 7. Tests

1. `diff_preview_is_parsed`: change, new file, truncated, lines that start with `-` or `+` themselves.
2. `edit_card_needs_the_diff_on_screen` at 152x42 and 80x24 (S4).
3. `card_words_ask_before_the_change`: `Apply` and `Skip`; `Keep` and `Undo` do not appear.
4. `two_waiting_edits_are_asked_one_at_a_time`.
5. `turn_active_keeps_the_text`.
6. `reads_are_grouped`.
7. `events_after_reconnect_are_not_repeated` (same `seq` twice).
8. `terminal_keys_go_to_the_program`: `ctrl y` with `F6` on sends `0x19` and decides nothing.
9. `terminal_output_cannot_escape`: `ESC]52`, `ESC[?1049l`, title changes; the canvas has only printable characters.
10. `paste_into_terminal_cannot_end_the_bracket`.
11. `editor_is_started_without_a_shell`: a path with spaces, `;` and `&` arrives as one argument.
12. The size and mode grid of 00 section 8.

**Manual, Windows (orchestrator), with a real model:** ask for a small edit in a scratch folder, apply it, skip one, `/run dir`, `F6`, `ctrl e`.
