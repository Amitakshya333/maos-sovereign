# MAOS Sovereign TUI: build orders

Status: approved by the owner on 2026-12-27.

Every decision is made in these files. Do not choose, redesign or improve. If a file does not answer a question, use section 9.

## 1. What to read

| You are | Read |
|---|---|
| Orchestrator | This file, then every order once |
| Worker | This file, your one order, and the prototype functions your order names |

`../BLUEPRINT.md` explains why. These orders say what. If they disagree, the orders win.

**The prototype is the visual spec.** It is a working terminal app in `../prototype/`:

```
node docs/cli-tui/prototype/maos-tui.mjs                      try it
node docs/cli-tui/prototype/maos-tui.mjs --test               its own checks
node docs/cli-tui/prototype/maos-tui.mjs --shot home 152x42   one frame as text (rooms: home team code inbox routines library system)
node docs/cli-tui/prototype/maos-tui.mjs --shot inbox 80x24 '{"theme":"light","open":true}' --ansi
node docs/cli-tui/prototype/maos-tui.mjs --faces              every face, cell by cell, as JSON
```

The prototype decides layout, spacing, colour, motion and wording. Its **data is sample data**: never copy names, files, numbers or messages from `data.mjs` into Rust. Where an order lists a "Differs from the prototype" row, the order wins.

## 2. The jobs

| Order | Job | Needs | Files it owns |
|---|---|---|---|
| 01A | Paste guard on Windows | nothing | `tui/input_reader.rs`, `tui/shell/app.rs`, `tui/mod.rs` |
| 01B | Make steering reach the running job | nothing | `sovereign-agent/src/ring/executor.rs`, `sovereign-agent/tests/ring_v2_tests.rs` |
| 02 | Drawing kit and faces | nothing | `tui/desk/{mod,canvas,tone,text,face,kit}.rs`, `tests/desk_kit_tests.rs`, `tests/fixtures/desk_faces.json` |
| 03 | Skeleton: state, input, network, top bar, overlays, empty rooms | 01A, 02 | `tui/desk/` except the files other orders own, `main.rs`, `terminal_prefs.rs`, `tests/desk_shell_tests.rs` |
| 04 | Home and Team | 03, 01B | `desk/rooms/{home,team}.rs`, `tests/desk_team_tests.rs` |
| 05 | Inbox, decisions, Dive | 03 | `desk/rooms/inbox.rs`, `desk/dive.rs`, `tests/desk_inbox_tests.rs` |
| 06 | Code | 03 | `desk/rooms/code.rs`, `desk/pty.rs`, `tests/desk_code_tests.rs`, `crates/sovereign/Cargo.toml` (one line), `Cargo.lock` |
| 07 | Library, Routines, System | 03 | `desk/rooms/{library,routines,system}.rs`, `tests/desk_rooms_tests.rs` |
| 08 | Final check and switch-over | all | `main.rs` default, fixes routed to the owning order |

Run 01A, 01B and 02 at the same time. Then 03 alone. Then 04, 05, 06 and 07 at the same time. Then 08.
Paths starting with `tui/` are under `crates/sovereign/src/`. Paths starting with `tests/` are under `crates/sovereign/`.

**One worker owns a file.** After 03 is merged, nobody edits a shared file (`msg.rs`, `state.rs`, `input.rs`, `net.rs`, `app.rs`, `kit.rs`, …) without the orchestrator. If your order needs a shared change, report it (section 9). The orchestrator makes shared changes one at a time.

## 3. Build beside, then switch

The new app is a new module: `crates/sovereign/src/tui/desk/`. The current app in `tui/shell/` keeps working and keeps its tests until order 08.

- Until 08: `sovereign tui` opens the current app. `MAOS_DESK=1 sovereign tui` opens the new one.
- Reuse from the current app by `use`, do not copy: `shell::theme::{Theme, ThemeId, ColorMode}`, all of `shell::approval_card`, `shell::state::{StatusSnapshot, is_loopback_url}`, `cli_output::{sanitize_terminal_text, sanitize_multiline_text}`, `terminal_prefs`, `daemon_client`.
- Do not change the behaviour of `tui/shell/` or `tui/{app,client,render,state}.rs`, except in 01A.
- Do not delete the old app. The owner decides that later.

## 4. Shape of the code

```
desk/
  mod.rs        module list, pub use app::run_desk
  app.rs        terminal setup, event loop, timers
  net.rs        runs effects in background tasks, core polling
  msg.rs        Key, Act, Fx, Msg, Room, Overlay
  state.rs      DeskState and shared data
  rows.rs       daemon JSON -> plain structs
  input.rs      key, paste, click, wheel
  canvas.rs  tone.rs  text.rs  face.rs  kit.rs
  chrome.rs     top bar, island, hints, composer, coworkers that react
  overlays.rs   search, help, model picker
  dive.rs       Dive panel
  pty.rs        terminal area in Code
  rooms/        mod.rs home.rs team.rs code.rs inbox.rs library.rs routines.rs system.rs
```

Flow, always in this direction:

```
key / click / paste -> state changes, returns Vec<Fx> -> net.rs runs each Fx in tokio::spawn
network result -> Msg -> state changes, returns Vec<Fx>
state -> render() -> Canvas -> ratatui
```

Hard rules:

1. **The event loop never awaits the network.** The current app does, which is why it stutters. Every daemon call runs in a spawned task and answers with a `Msg`.
2. `render` takes `&mut DeskState`, width and height, and returns a `Canvas`. It makes no calls and reads no clock. Time is `state.now`, in seconds as `f64`.
3. Rooms draw with truecolor values only. `canvas.rs` converts to 256 colours, 16 colours, no colour and ASCII in one pass at the end. Rooms never check the colour mode.
4. Every string that came from the daemon, a file or a model goes through `sanitize_terminal_text` (one line) or `sanitize_multiline_text` (many lines) in `rows.rs`, before it enters the state.
5. No `unwrap`, `expect` or `panic!` outside tests.
6. No new dependency except `vt100` in order 06.
7. Functions keep the prototype's names, so anyone can compare the two.
8. JavaScript `Math.round(x)` is `(x + 0.5).floor()` in Rust, not `x.round()`.

## 5. Words on screen

- Plain sentences. No exclamation marks, no emoji, no all-caps.
- Never show: run ids, step ids, approval ids, raw tool names, JSON, model reasoning (`thinking` events), stack traces. System > Activity is the one exception and may show ids.
- Show people by name, never "agent", "bot" or "lead".
- Errors say what happened and what to do next. Example: `The daemon is not running. Press ctrl r to try again.`
- Use the sentences written in the orders exactly.

## 6. Safety rules

These protect the owner's email, files and computer. Each needs a test in the order that builds it. Do not weaken one to make a test pass.

| # | Rule |
|---|---|
| S1 | `ctrl y` and clicks never send email. Only `/send`, typed by hand, does. |
| S2 | A pasted or completed `/send` never sends, on any system. |
| S3 | `/send` is bound to one approval id and the draft's SHA-256. If the draft changed, ask again. |
| S4 | A decision applies only to a card whose buttons were drawn in the last frame (`shown_card`). Otherwise the key brings the card into view and decides nothing. |
| S5 | A card that has been on screen for less than 0.6 s ignores keys and clicks. |
| S6 | Before allowing, fetch the approval again. If it is gone, blocked by policy or its draft changed, do not allow. (Same as `SubmitApproval` in `tui/shell/app.rs`.) |
| S7 | If the connection is not `Connected`, decisions are off. Say `Not connected. Decisions wait until the daemon answers.` |
| S8 | Dive: no answer before the countdown ends means no. Never offer "always". `esc esc` stops it. Never edit `crates/sovereign-agent/src/dive/` or anything in `crates/sovereign-dive/`. |
| S9 | Dive works only when the daemon is on this computer (`is_loopback_url`). |
| S10 | Text from outside cannot control the terminal. Program output in the Code terminal is drawn only through the `vt100` parser. |
| S11 | Never log or print a token, password, email body or file content. |

## 7. Working rules

- Branch `feat/tui-desk`, from `main` at `574d0e2`. Each worker uses its own branch and git worktree from it. The main checkout `C:\maos-sovereign` stays untouched.
- `docs/cli-tui/` is **not committed yet**. Copy `BLUEPRINT.md`, `orders/` and `prototype/` into `feat/tui-desk` as its first commit, so every worktree has them.
- Second commit, made by the orchestrator before any worker starts, so that no two workers edit the same file: `pub mod desk;` in `tui/mod.rs`, a `tui/desk/mod.rs` with only a `//!` line, and `rgb_to_ansi256` in `tui/shell/theme.rs` changed to `pub(crate)`. Nothing else.
- Local commits on these branches are fine. **Do not push, open a pull request, or merge into `main`.** The owner does that.
- Workers on another machine: move branches with `git bundle`. Do not send the code anywhere else.
- Never print, copy or commit tokens, `sovereign.toml` secrets or files from the data folder.
- Do not touch other branches or worktrees. Do not stop programs you did not start.
- Tests use fake data and `ratatui::backend::TestBackend` or `Canvas`. They never need a model, a GPU or the network.

## 8. Done means

Run in the repo root. Paste the last lines of each into your report.

```
cargo fmt --all -- --check
cargo clippy --locked -p sovereign -p sovereign-agent --all-targets --features sovereign-kb/ort-load-dynamic -- -D warnings
cargo test --locked -p sovereign --test tui_shell_tests          (51 tests pass today)
cargo test --locked -p sovereign <your test files>
```

The orchestrator also runs, before each merge: `cargo test --locked -p sovereign -p sovereign-agent --features sovereign-kb/ort-load-dynamic`, and `pwsh -NoProfile -File scripts/check-industry-words.ps1`.
Orders 01A, 03, 05 and 06 contain Windows-only behaviour: the orchestrator must build and test them on Windows too.

Every room must also pass this grid, with no panic, no text outside its area and no missing decision row:
sizes 60x18, 80x24, 100x30, 120x36, 152x42, 220x60; dark, light and high contrast; truecolor, 256, 16, no colour, ASCII; and the states loading, empty, error, reconnecting, daemon down, old data.

Report format, one message:

```
ORDER <n> DONE | BLOCKED
Branch and commit:
Checks: <command> -> <last line>
Safety rules covered: S1 (test name), ...
Differences from the order: none | <list>
Not checked:
```

"Not checked" is never a problem. A check reported as passed that was not run is.

## 9. When you are blocked

Stop and report. Do not guess and do not work around it. Use this form:

```
BLOCKED ORDER <n>
What the order says:
What I found: <file:line>
Smallest change that would unblock me:
```

The orchestrator may decide: names of private helpers, test structure, file moves inside one worker's own files, and repairs for a wrong line number. Everything the owner would see, any safety rule, any daemon change not listed here, and any new dependency goes to the owner.

## 10. Not in this build

New coworker (needs a daemon endpoint; hide the button), coworker looks chosen by the user, old `/api/chat` sessions, mail account and peer setup, vault source setup and discovery, Dive voice, the desktop notch, onboarding, Linux and macOS terminal in Code, a text editor inside Code. For these, search shows nothing. Do not build placeholders.
