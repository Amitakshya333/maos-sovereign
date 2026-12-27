# Order 08: final check and switch-over

One worker with Windows access, or the orchestrator. Everything before must be merged into `feat/tui-desk` and green.

## 1. Compare with the prototype

For each room, at 152x42, 100x30 and 80x24, dark and light: run `--shot` and the same frame from Rust, put them side by side, and list every difference that is not in an order's "Differs" list, tables or real data. Add a hidden developer command for the Rust side, in debug builds only: `sovereign tui --shot {room} {W}x{H}` with the fake data of the tests.

Route each difference to the worker who owns the file. Do not fix rooms yourself.

## 2. Real terminal, on Windows, in a Herdr pane, with the real daemon

| # | Do | Expect |
|---|---|---|
| 1 | Start | first frame under 200 ms, no flicker |
| 2 | Leave it idle for 60 s | under 1% CPU of one core |
| 3 | Type fast while a job streams | no lost or late letters |
| 4 | Resize to 60x18 and back, also during a stream | no broken lines |
| 5 | Click faces, rows, tabs, buttons; wheel everywhere; `F3`, select, copy | works |
| 6 | Paste 200 lines; paste `/send` | text stays in the box; never sent |
| 7 | Give Ring a job that needs Analyst | plan, join, steps, answer, file |
| 8 | Write a note while it works | it is used |
| 9 | Email draft to a test address of the owner's own local mail | `ctrl y` refuses, `/send` sends, `ctrl x` in the delay stops it |
| 10 | Stop the daemon, start it again | sentences of order 03; decisions off in between |
| 11 | Code: apply, skip, `/run dir`, `F6`, `ctrl e` | works |
| 12 | Dive in dry run on Calculator; `esc esc` | stops at once |
| 13 | `ctrl c` twice; also kill a debug build with a forced panic | terminal is normal again: cursor, colours, mouse, no `[<35;` text |
| 14 | `NO_COLOR=1`, light theme, high contrast, `faces simple`, reduced motion | readable, selection visible |
| 15 | On Linux over SSH | faces, mouse, paste |

For 9 ask the owner first. Do not send to anybody else.

Write the result of each row into your report: pass, fail with a picture or text, or not tested and why.

## 3. Switch

Only when section 2 has no failure in rows 1, 3, 5, 6, 9, 10, 12 and 13:

- `sovereign tui` opens the new app. `MAOS_DESK=0 sovereign tui` opens the previous one. `--classic` stays as it is. Remove the need for `MAOS_DESK=1`.
- Update the `sovereign tui` part of `docs/ring/CLI.md`: rooms, keys, `/send`, `F3`, `F6`, settings, `MAOS_DESK=0`. Nothing else.
- Do not delete `tui/shell/`.

## 4. Full gate, on Windows

```
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --features sovereign-kb/ort-load-dynamic -- -D warnings
cargo test --locked --workspace --features sovereign-kb/ort-load-dynamic
pwsh -NoProfile -File scripts/check-industry-words.ps1
```

## 5. Hand over to the owner

Branch name and commit, the table of section 2, test totals, the known gaps, and how to try it in one line. Then stop. **The owner looks at it and decides about the merge.**
