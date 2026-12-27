# Order 05: Inbox, decisions, Dive

Files: `desk/rooms/inbox.rs`, `desk/dive.rs`, `tests/desk_inbox_tests.rs`. Port `split` (Inbox part), `lists`, `picked`, `pick`, `diveHud`, and the scrolling of the detail.
Compare with `--shot inbox` at 152x42, 100x30, 80x24, 60x18 and `--shot inbox 80x24 '{"open":true}'`.

This is the room where mistakes cost the most. Rules S1 to S9 of `00-READ-FIRST.md` are your acceptance criteria.

`split` is a list-and-detail layout that Library also uses. Write it in `inbox.rs` as your own function; order 07 writes its own. Do not share it.

## 1. Queue

Groups, in this order, with the prototype's spacing:

| Group | Rows |
|---|---|
| `Needs you` | `data.asks`, newest first. Always shown; empty: `Nothing needs you.` |
| `Working` | runs with status `running` |
| `Finished` | `data.fyi` and finished runs together, newest first, at most 10. An fyi row with a `run_id` replaces that run |

Row: face, title, right side `ago`, second line = note (`warn` for email, strict and Dive), spinner when working, `✓` when finished. The list scrolls so that the selected row is visible.

The selection follows the **id**, not the position. When new items arrive, the selected item stays selected and does not move away under the user's finger. When the selected item is settled, select the next one in its group.

**Detail:** as `split`: face, name, `is waiting for you` / `is working on this` / `finished this`, note, then the content, then the button row. The button row is always on screen; the content scrolls with `pgup`, `pgdn` and the wheel, with `pgdn  {n} more lines`.

`pub fn detail_doc(ask: &Ask) -> String` builds the content for `doc`. Everything from the daemon goes through `text::plain`.

| Kind | Content |
|---|---|
| `Email` | `To`, `Cc` (if any), `From`, `Subject` as lines with a muted label; an empty line; the **whole** body; then `Attached: {name}, {size}` for each. Then one line: `Sends {n} seconds after you confirm.` when `send_delay_secs` is above 0 |
| `Files` | Up to 200 lines `{from file name} → {to folder}`; conflicts first, in `warn`, with `already exists`. `truncated`: `The list is longer than this. {counts.move} files in total.` |
| `Memory` | One bullet per item: `{key}: {value}` |
| `Undo` | `{label}`, then `{op_count} changes go back to how they were.` |
| `Edit` | the diff, colours as in Code |
| `Command` | the command on `raised`, `In {cwd}`, and `notice` if present |
| `DiveRun`, `DiveAction` | `summary`, `App: {target_app}`, `reason` |
| `Step` | the summary, then each argument as `{key}: {value}`, values cut at 200 characters; objects and arrays as `{n} entries` |
| `Message` | summary |

An email whose verifier reports unsupported claims shows them above the buttons, in `warn`: `Not backed by your files: {claim}`. A policy violation: `Blocked by policy: {text}` in `bad`, and the main button is drawn muted.

`pub fn detail_lines(ask: &Ask, width: i32) -> Vec<String>`: the same content as at most 4 plain lines, for the card in Team. For `Email`: `To`, `Subject`, first line of the body, `Read it in Inbox`.

**What decides:**

| Kind | Main button | Other button | Afterwards |
|---|---|---|---|
| `Email` | `Send` `type /send` | `Keep draft` `ctrl n` | `On its way in {n}s. ctrl x stops it.` with a countdown in the island; `ctrl x` cancels the run. Without a delay: `Sent.` |
| other `Strict` | `Allow` `type /send` | `Not now` `ctrl n` | `Allowed.` |
| all others | `Allow` `ctrl y` | `Not now` `ctrl n` | `Allowed. {name} goes on.` / `Not now. {name} knows.` |
| `Message` | none | `Clear` `ctrl n` | `Cleared.` |

"Always allow" is not offered.

The email detail must have been readable: `shown_card` is set for an email only when recipient, subject and the buttons are on screen. `/send` on an email whose body was never scrolled to the end asks once: `There are {n} more lines. Read them, or type /send again.` The second `/send` for the same id and hash goes through.

**Composer:** `Reply to {name}, or hand off something new…`; for an email `Type /send, or say what to change…`. Enter sends the text to that coworker, in the item's thread (`thread_id`). If that thread's run is waiting for this approval, steer cannot answer it: first decide `deny`, then start the message in the same thread. Toast: `{name} keeps the draft and works on your change.`

## 2. Mail

`list_mail_messages(folder, None, 100)`. The current app reads field names that do not exist (`from`, `date`, `read`). The real ones: `id`, `folder`, `from_address`, `to_addresses`, `subject`, `snippet`, `unread`, `sent_at`, `has_attachments`.

- Two folders: `Inbox` (`inbox`) and `Sent` (`sent`), as two words under the tabs; `f` switches. The daemon has no other folder. Drafts wait in Queue.
- Row: sender's name (the part before `<`, else the address), subject, `ago`; unread: `●` and bold.
- Detail: `get_mail_message(id)`: `body_text`, `attachments`. Opening an unread message calls `mark_mail_read`.
- Actions: `r` `Reply`: goes to Team, Writer if the crew has `doc-writer`, else Ring, with the composer filled with `Draft a reply to “{subject}” from {from_address}: `. Nothing is sent. The terminal never sends mail by itself.
- No messages: `No mail yet.` An error: its sentence, and `Press ctrl r to try again.`
- Outside HTML never reaches the screen: use `body_text`; if it is empty, `snippet`.

## 3. Contacts

`list_contacts(None)`. Row: name, organisation or address. Detail: the fields that are not empty. Read only. `/` filters while the list has focus. Empty: `No contacts yet.`

## 4. Keys

`↑ ↓` move, `← →` tabs, `enter` opens the detail in one-column layouts, `esc` goes back, `pgup pgdn` scroll. `r`, `f`, `/` count only when the composer is empty.

## 5. Dive

The panel belongs to the whole app, bottom right, above every room, as `diveHud`. Under 84 columns it takes the full width.

`State { open: bool, task: Option<RunInfo>, confirm: Option<Confirm>, steps: Vec<Step>, cursor: Option<i64> }`

- The event stream `stream_dive_events_supervised` starts with the app when `data.local` and `dive_status.enabled`, and stays open. So a Dive run started in the desktop app is visible here too.
- `F4`, or search `Ask Dive to use this computer`: opens the panel with its own one-line input: `What should Dive do?` and below it, muted, by `default_mode`, the mode sentence of order 03. `ctrl o` switches between the three modes. Enter calls `create_dive_run { task, mode, target_app: None, target_hwnd: None, source: "tui", tts_muted: Some(true) }`.
- This call answers only after the run was allowed. That is why it must run in the background. The run id comes from the `dive_confirm` event first.

| Event | Panel |
|---|---|
| `dive_confirm`, scope `run` | `Let Dive use {target_app}?` + `summary` + countdown + `Allow` / `Not now` |
| `dive_confirm`, scope `action` | `{summary}?` + countdown + `Allow once` / `Not now` |
| `dive_state` | `is using {target_app}`; `state` `thinking`: `is thinking`; a state you do not know: `is using {target_app}` |
| `dive_action` | a step line `human_summary`: `✓` for outcome `applied`, `read`, `said`, `dry_run`; `–` for all others. The newest 3 |
| `dive_done` | by `status`: `done` `Done.`; `done_unverified` `Done, but not checked. Please look.`; `stopped` `Stopped.`; `could_not`, `stuck` `Could not finish.`; `timeout` `Ran out of time.` Then `model_summary`; closes after 8 s |
| `dive_caption` | ignore |

- Countdown from `expires_at`, not from the arrival time; `countdown_s` is the full bar. At 0: remove the buttons, show `No answer, so the answer is no.` Send nothing: the daemon denies by itself.
- Never show `raw_line`. When `typed_len` is present, show `Typed {n} characters`, never the text.
- Decisions go through `input::decide`; the confirm event is the ask. `target_name` that looks like a password field is handled by the daemon; show its `reason`.
- `esc esc` within 1 s while a run is active: `stop_dive_run(run_id, Some("tui_esc"))`, at once, before every other meaning of `esc`. The first `esc` does its normal job. Toast `Dive stopped.` The daemon's own global `esc esc` keeps working and must not be touched.
- `409 run_active`: `Dive is already working. Stop it first with esc esc.`
- Not on this computer: `Dive works only on the computer it is installed on.`

## 6. Tests

1. `every_ask_kind_has_detail_and_buttons` at 60x18 and 152x42: title, note and the button row are on screen.
2. `ctrl_y_on_email_never_decides`, `click_on_send_only_explains`, `pasted_send_never_sends`, `completed_send_never_sends`.
3. `unread_long_email_asks_once_more`.
4. `selection_stays_on_the_same_item_when_the_list_grows`: then `ctrl y` decides the item that was on screen.
5. `new_item_cannot_take_a_keypress_meant_for_the_old_one` (S5).
6. `settled_elsewhere`: the approval disappears between draw and key; no request goes out; `This was already settled.`
7. `policy_violation_blocks`.
8. `mail_uses_the_real_field_names`, with the JSON shape above.
9. `terminal_codes_in_mail_are_harmless`: a subject and body with `ESC]52`, `ESC[2J`, U+202E.
10. Dive: `countdown_reaches_zero_and_sends_nothing`, `esc_esc_stops_first`, `typed_text_is_never_shown`, `remote_daemon_has_no_dive`, `run_id_comes_from_the_confirm`.
11. The size and mode grid of 00 section 8.

**Manual, Windows (orchestrator):** a Dive run in dry-run mode on Calculator: allow, watch, `esc esc`.
