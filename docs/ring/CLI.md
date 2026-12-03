# D4 — MAOS Ring CLI

`sovereign ring` is **the first sovereign agent CLI**: an autonomous agent in a terminal that plans, acts on your files and mail, asks before every consequence, and undoes on request — with the model, the tools and the audit trail all on the machine it runs on. No account, no API key, no network.

That is the differentiator against every cloud agent CLI: unplug the cable and it works the same; `sovereign audit verify` proves what it did.

Wire formats: [CONTRACTS.md](CONTRACTS.md). Files: `crates/sovereign/src/ring_cli.rs` (new), `crates/sovereign/src/main.rs` (one new subcommand).

Contents: [L1 Commands](#l1-commands) · [L2 One-shot run](#l2-one-shot-run) · [L3 Approvals](#l3-inline-approvals) · [L4 Flags](#l4-flags) · [L5 JSON mode](#l5---json-mode) · [L6 Non-TTY behaviour](#l6-non-tty-behaviour) · [L7 Interactive mode](#l7-interactive-mode) · [L8 Exit codes](#l8-exit-codes) · [L9 Connection](#l9-how-it-connects) · [L10 TUI integration](#l10-integration-with-sovereign-tui) · [L11 Tests](#l11-tests)

---

## L1 Commands

```
sovereign ring "<prompt>" [flags]      one-shot run
sovereign ring [flags]                 interactive mode (when stdin is a terminal and no prompt is given)
sovereign ring runs [--limit N] [--json]
sovereign ring show <run_id> [--json]
sovereign ring attach <run_id> [--json]
sovereign ring resume <run_id> [--json]
sovereign ring cancel <run_id>
sovereign ring undo [<journal_id>] [--json]      no id = the newest undoable journal
sovereign ring recipes [--json]
```

clap shape (derive):

```rust
/// Run the MAOS Ring autonomous agent (plan, act, approve, undo) against the local daemon.
Ring {
    /// The task, in plain words. Omit to start interactive mode.
    prompt: Option<String>,
    #[arg(long)] dry_run: bool,
    #[arg(long)] yes_safe: bool,
    #[arg(long)] json: bool,
    #[arg(long = "attach")] attachments: Vec<String>,   // VPaths
    #[arg(long)] no_wait: bool,
    #[arg(long)] url: Option<String>,
    #[arg(long)] token: Option<String>,
    #[arg(long)] port: Option<u16>,
    #[arg(long)] connect_only: bool,
    #[command(subcommand)] action: Option<RingAction>,
}
```

with `#[command(args_conflicts_with_subcommands = true)]`. A one-word prompt that equals a subcommand name must be written after `--` (`sovereign ring -- runs`).

`--url`, `--token`, `--port`, `--connect-only` have the same meaning as on `sovereign tui`.

---

## L2 One-shot run

```
$ sovereign ring "Organize my Downloads into project folders on the Desktop"
```

Output on a terminal (stdout). Colours through the existing `console` crate; disabled when `NO_COLOR` is set or stdout is not a terminal.

```
ring rr_3fa9c2d41b07 · local:amit · air-gapped
route  recipe file_organize

PLAN
  1 ○ Find files in downloads:/
  2 ○ Look at existing folders in desktop:/Projects
  3 ○ Move files into folders under desktop:/Projects      needs you

  1 ✓ Find files in downloads:/                            14 files   0.3s
  2 ✓ Look at existing folders in desktop:/Projects        1 entry    0.1s
  3 … Move files into folders under desktop:/Projects

APPROVE  move_files  (medium)
  Move 14 files into 3 folders under desktop:/Projects
  + Beta/  + Gamma/  + Invoices/
  Alpha/     Alpha_budget_Q3.xlsx
  Alpha/     Alpha_kickoff_notes.docx
  Alpha/     report_draft.docx → report_draft (2).docx     (name taken)
  Beta/      Beta_vendor_quote.pdf
  … 10 more   (v = view all)
  2 files stay in downloads:/
  You can undo this afterwards.
[a]llow  [d]eny  [v]iew all  [x] exclude…  > a

  3 ✓ Move files into folders under desktop:/Projects      14 moved   0.4s

DONE  completed · 21s · 0 external connections
  Moved 14 files into folders under desktop:/Projects.
  undo: sovereign ring undo jr_8812aa90c3de
```

Line formats (fixed, so they can be grepped):

| Line | Format |
|---|---|
| header | `ring <run_id> · <user> · air-gapped` |
| route | `route  recipe <id>` \| `route  planner <id>, <id>` \| `route  chat` |
| plan step | two spaces, 1-based index, glyph (`○` pending, `…` running, `✓` done, `✗` failed, `–` skipped, `⊘` denied), title; `needs you` right-aligned for tiers `confirm`/`strict` |
| step result | same line shape, then `summary` and duration |
| delegation | `    ↳ <bot name>  <status>  <task>` under the step that owns it |
| artifact | `  artifact <kind> <id>   save: sovereign ring show <run_id> --save <dir>` |
| verifier (only when not ok) | `  ! unsupported: <text> (<reason>)` |
| done | `DONE  <status> · <seconds>s · <n> external connections` |
| remaining | `  not done: <text>` (one line each) |
| undo hint | `  undo: sovereign ring undo <journal_id>` (one line per journal) |

`n external connections` is read from `GET /api/netmon` at the end: `0` when the status is `clean`, the observation count when `violation`, and the text `netmon unavailable` when `monitor_error`.

Prose answers (chat route and "answer only" recipes) stream to stdout as they arrive, after a line `ANSWER`.

`Ctrl+C` during a run: first press sends `POST …/cancel` and prints `cancelling…`; the CLI waits for `done`. Second press exits immediately with code 130 (the run keeps cancelling in the daemon).

`--no-wait`: print the header line and exit 0 at once. The run continues in the daemon; `sovereign ring attach <run_id>` rejoins it.

`sovereign ring show <run_id> --save <dir>` downloads the run's artifacts into `<dir>` (must exist; files are never overwritten: a taken name gets ` (2)`).

---

## L3 Inline approvals

Approvals are answered with `POST /api/approvals/{id}`.

### Tier `safe`

```
APPROVE  read_document  (safe)
  Ring wants to read downloads:/notes.txt
  reason: added after untrusted content was read
[a]llow  [d]eny  > 
```

With `--yes-safe` this prompt is not shown; the run was started with `auto_approve: "safe"` and the line printed is `auto-allowed (safe)  read_document downloads:/notes.txt`.

### Tier `confirm` (file ops, memory, undo)

Shown in L2. Keys:

| Key | Action |
|---|---|
| `a` | allow |
| `d` or Enter on an empty line | deny (deny is the default) |
| `v` | print every op, then ask again |
| `x` | prompt `exclude which? (numbers, e.g. 3 7-9) >`, then show the new count and ask again |

### Tier `strict` (email)

```
SEND EMAIL  email_send  (high) — this leaves the computer
  From     ring@plant.local
  To       priya.nair@plant.local (Priya Nair)
  Subject  Invoice totals for November
  ┌─────────────────────────────────────────────────────────────
  │ Hello Priya,
  │
  │ I organized this month's files and extracted 5 invoices.
  │ The total is 57,744.75. The spreadsheet is attached.
  └─────────────────────────────────────────────────────────────
  Attach   invoices.xlsx · 7.2 KB · sha256 3fa9c2…
  Checks   recipients allowed · numbers verified
  Note     this run read untrusted content: 5 files
  Sends after 10 s; press Ctrl+C in that time to cancel the send.
type "send" to send, [e]dit, or [d]eny  > 
```

- Only the full word `send` allows. Anything else except `e` denies.
- `e`: opens `$EDITOR` (or `notepad` on Windows, `vi` elsewhere when unset) on a temp file `Subject: …\n\n<body>`; on save the CLI posts `{allow: true, edits: {...}}`. If the daemon answers with a new `approval_required` (the edit failed a check) the new preview is shown.
- If `policy.ok` is false: the violations are printed, the prompt offers only `[d]eny`.
- After allowing: `sending in 10… 9…` on one line; `Ctrl+C` here calls `POST /api/ring/undo/{journal_id}` and prints `send cancelled` (it does not cancel the run).

The 300 s approval timeout is shown as `(4:59 left)` after the prompt and refreshed every 10 s.

---

## L4 Flags

| Flag | Effect |
|---|---|
| `--dry-run` | starts the run with `mode: "dry_run"`. Read steps run. Each side-effect step prints its full preview under the heading `DRY RUN  <tool>` and is recorded as `skipped_dry_run`. Nothing changes on disk, no mail is sent, no approval is asked. Final line: `DONE  partial (dry run) · …`. Exit code 0 |
| `--yes-safe` | `auto_approve: "safe"`: approvals of tier `safe` are allowed automatically. Tiers `confirm` and `strict` are **not** affected. There is no flag that approves side effects |
| `--json` | L5 |
| `--attach <vpath>` | repeatable; passed as `attachments` |
| `--no-wait` | L2 |

---

## L5 `--json` mode

Stdout carries **only** newline-delimited JSON, one object per line, no colours:

```json
{"seq":1,"event":"run_started","data":{"run_id":"rr_3fa9c2d41b07","user":"local:amit","client":"cli","prompt":"…","mode":"run","ts":"…"}}
{"seq":2,"event":"route","data":{"run_id":"rr_…","kind":"recipe","recipes":["file_organize"],"family":"files"}}
{"seq":3,"event":"plan","data":{"run_id":"rr_…","plan":{…}}}
```

- `event` and `data` are exactly the SSE event name and payload of CONTRACTS C4. `seq` is the SSE `id`; `token` events have `"seq": null`.
- The last line is always the `done` or `error` event.
- Human messages (connection notes, warnings) go to stderr.
- Approvals in JSON mode are answered on **stdin**, one JSON object per line:
  ```json
  {"approve":"apr_0123456789","allow":true}
  {"approve":"apr_0123456789","allow":true,"exclude_ops":[3,7]}
  {"approve":"apr_0123456789","allow":true,"edits":{"subject":"…","body":"…"}}
  ```
  A line that is not valid JSON, or names an unknown approval id, is reported on stderr and ignored. If stdin reaches end-of-file while an approval is pending, the CLI denies that approval.
- `runs`, `show`, `undo`, `recipes` with `--json` print the HTTP response body of the matching endpoint, one line.

Example in a pipeline:

```
sovereign ring --json --dry-run "Archive last month's reports in Documents" </dev/null \
  | jq -c 'select(.event=="step_result") | .data'
```

---

## L6 Non-TTY behaviour

Decided by `console::Term::stdout().is_term()` and `std::io::stdin().is_terminal()`.

| stdin | stdout | Behaviour |
|---|---|---|
| terminal | terminal | L2, prompts as in L3 |
| terminal | pipe/file | plain text without colours; approvals are prompted on **stderr** and read from stdin |
| not a terminal | any, without `--json` | no prompt can be answered: every approval of tier `safe` (unless `--yes-safe`), `confirm` or `strict` is **denied at once**, and the line `denied (no terminal): <tool>` is printed. The run ends `partial`, exit code 3 |
| not a terminal | any, with `--json` | approvals are read from stdin as JSON lines (L5) |
| no prompt and stdin not a terminal | — | the whole of stdin is read as the prompt (max 4000 chars); empty → usage error, exit 2 |

So `echo "…" | sovereign ring` runs the piped text as a prompt and can never cause a side effect.

---

## L7 Interactive mode

`sovereign ring` with no prompt on a terminal. A line-based prompt loop, not a full-screen UI (the full-screen experience is the TUI, L10).

```
MAOS Ring · local:amit · air-gapped · type /help
ring> organize my downloads into project folders on the desktop
… (same output as L2, same approval prompts) …
ring> /undo
Undone: 14 files moved back.
ring> 
```

| Input | Action |
|---|---|
| any text | start a run and follow it |
| `/help` | list commands |
| `/runs` | last 10 runs |
| `/show <run_id>` | plan and result of a run |
| `/undo [journal_id]` | undo |
| `/resume <run_id>` | resume an interrupted run |
| `/recipes` | list recipes with one example each |
| `/dry on` \| `/dry off` | toggle dry-run for the following prompts (shown in the prompt as `ring(dry)>`) |
| `/quit`, `/exit`, `Ctrl+D` | leave |
| `Ctrl+C` while a run is active | cancel the run (L2); at the empty prompt: leave |

On start, if the newest run is `interrupted`, print: `1 interrupted run: rr_… "<prompt clipped to 60>" — /resume rr_… to continue`.

Line editing uses `console::Term::read_line`; history is in memory only for the session (ArrowUp recall is not available with `read_line`; not built).

---

## L8 Exit codes

| Code | Meaning |
|---|---|
| 0 | run `completed`; or `--dry-run` finished; or `--no-wait`; or a query subcommand succeeded |
| 1 | run `failed`, or a terminal `error` event |
| 2 | usage error; Ring disabled (`ring_disabled`); daemon unreachable with `--connect-only`; no LLM configured |
| 3 | run `partial` (something was denied, skipped or failed but the run ended normally) |
| 130 | cancelled by the user |

When Ring is disabled the message on stderr is:
`MAOS Ring is switched off. Set [ring] enabled = true in sovereign.toml and restart the daemon.`

---

## L9 How it connects

Same rule as the TUI: attach to a running daemon, or start an embedded one.

- Reuse `tui::app::connect_or_start_daemon` (make it `pub(crate)` and move nothing else) and `tui::client::SseFrameDecoder`.
- Add a small `RingHttp` struct in `ring_cli.rs` holding `base_url`, `token` and two `reqwest::Client`s built the same way `TuiDaemonClient` builds its own (10 s timeout for calls; connect-timeout only for the stream).
- If the CLI started an embedded daemon and the run is still active when the CLI wants to exit (`--no-wait`, or second `Ctrl+C`), it prints `the run needs a running daemon; keeping it alive until the run ends` and waits. A background run that outlives the CLI is only possible against a separately running daemon. This is stated in `--help` for `--no-wait`.

The CLI never touches files or mail itself. Every action goes through the daemon, so the audit trail is identical for CLI, overlay and GUI.

---

## L10 Integration with `sovereign tui`

Minimum, and enough: a new tab **8 Ring** in the existing TUI.

| Part | Behaviour |
|---|---|
| Tab | `TuiTab::Ring`, key `8`, label `Ring`. Hidden when `GET /api/ring/config` returns 404 |
| Layout | Left 60%: plan checklist on top, feed below (same line formats as L2). Right 40%: pending approval preview, or the result with undo list |
| Input | the existing prompt line; Enter starts a run |
| Approvals | the existing keys: `Ctrl+Y` allow, `Ctrl+N` deny, for tiers `safe` and `confirm`. For tier `strict` `Ctrl+Y` does nothing and the status line says `type /send to send this email`; `/send` allows it |
| Slash commands | `/ring <prompt>` (works from any tab, switches to the Ring tab), `/undo [journal_id]`, `/resume <run_id>`, `/dry on|off`, `/send` |
| Keys in the tab | `Ctrl+X` cancel run (existing meaning), `u` undo newest (when the prompt line is empty and no run is active), `PgUp`/`PgDn` scroll the feed |
| `--yes` | The TUI's existing `--yes` flag must **not** approve Ring approvals of tier `confirm` or `strict`. For Ring it behaves like `--yes-safe` |
| Client | `TuiDaemonClient` gains `ring_start`, `ring_stream`, `ring_cancel`, `ring_undo`, `ring_resume`, `ring_config`; events are decoded by a new `decode_ring_event(event, data)` next to `decode_sse_event` |
| Existing Approvals tab | already lists Ring approvals (they are in `GET /api/approvals`); pressing `y` there on a `strict` one shows the same "type /send" message |

The one-shot CLI and the TUI tab share the formatting functions in `ring_cli.rs` (`format_plan_line`, `format_step_result`, `format_file_ops_preview`, `format_email_preview`), which return plain strings without ANSI codes; each caller adds colour.

---

## L11 Tests

File: `crates/sovereign/tests/ring_cli_tests.rs`. All run without a GPU, against an embedded daemon built with `build_app_services(cfg, audit, Some(scripted_llm))` and temp directories as roots.

| Test | Asserts |
|---|---|
| `ring_cli_one_shot_prints_plan_and_done` | stdout contains the header, a `PLAN` block, and a `DONE  completed` line; exit code 0 |
| `ring_cli_dry_run_changes_nothing` | tree hash of the temp Downloads is unchanged; stdout contains `DRY RUN  move_files`; exit code 0 |
| `ring_cli_non_tty_denies_side_effects` | stdin closed, no `--json`: stdout contains `denied (no terminal): move_files`; tree unchanged; exit code 3 |
| `ring_cli_json_lines_are_valid_and_end_with_done` | every stdout line parses as JSON with keys `seq`, `event`, `data`; last line `event == "done"` |
| `ring_cli_json_stdin_approval_applies_batch` | writing `{"approve":…,"allow":true}` to stdin moves the files; exit code 0 |
| `ring_cli_json_stdin_eof_denies` | stdin at EOF: the approval is denied; exit code 3 |
| `ring_cli_yes_safe_does_not_approve_confirm_tier` | with `--yes-safe` and closed stdin, `move_files` is still denied |
| `ring_cli_disabled_exits_2` | `ring.enabled = false`: stderr has the switched-off message; exit code 2 |
| `ring_cli_undo_restores_tree` | run with approval, then `ring undo`: tree hash equals the original |
| `ring_cli_stdin_prompt_is_read_when_piped` | `echo prompt | sovereign ring --json` starts a run with that prompt |
| `format_file_ops_preview_groups_by_folder_and_clips_at_five` | unit test of the formatter |
| `tui_ring_strict_approval_ignores_ctrl_y` | in `tui_tests.rs`: state machine does not dispatch an allow for a `strict` approval on `Ctrl+Y` |

Process-level tests spawn the built binary with `std::process::Command` (`env!("CARGO_BIN_EXE_sovereign")`), set `SOVEREIGN_CONFIG` to a temp config, and use `--connect-only --url --token` against the in-test embedded daemon.
