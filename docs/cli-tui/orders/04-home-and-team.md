# Order 04: Home and Team

Files: `desk/rooms/home.rs`, `desk/rooms/team.rs`, `tests/desk_team_tests.rs`. Port `home`, `desk`, `team`, `roster`, `message`, `live`, `askCard`, `aside`, `STARTERS`.
Compare with `--shot home` and `--shot team` at 152x42, 100x30, 80x24, 60x18.

## 1. Home

| Prototype | Differs in Rust |
|---|---|
| Six sample coworkers | `data.crew`. More than six: show the first six; the others are in Team and search |
| `desk()` left side | `data.asks`, newest first, at most 4; then coworkers who are working now (a run with status `running`), as live rows |
| `AWAY` | Runs with status `completed`, `partial` or `failed` that finished after `data.last_seen`, newest first, at most 4. If there are none: the newest 4 finished runs, and the heading reads `Finished lately` instead of `While you were away` |
| Text of a finished row | First line of `summary` without marks; if empty, the shown prompt. Failed: `Could not finish: ` before it, sign `×` in `bad` |
| Right-hand text | `ago(...)` |
| `TODAY` | Below |

- Greeting: `Good morning.` before 12, `Good afternoon.` before 18, `Good evening.` after. Then `One thing needs you.`, `Two things need you.`, … up to nine in words, then digits. None: `Nothing needs you.`
- Daemon still loading: the coworkers are drawn asleep and the line reads `Starting…`. First data arrives: they wake up. No crew (Ring off): one face with `Ring is turned off in sovereign.toml.`
- `enter` in the composer sends to the selected coworker (`start_message`) and moves to Team.
- `enter` on a row opens it: ask -> Inbox, Queue, that item; finished or live -> Team, that thread. **Home never decides.** `ask()` returns `None`.
- **Today line:** from `data.routines`. One dot for each enabled routine with `next_run_at` or `last_run_at` today (local time). Range 8 to 18 o'clock; extend it to include earlier or later items. Past = `faint`, coming = coworker colour. Label = `title_sentence`, cut so that it does not touch the next label; a label that has no room for 4 characters is left out. No routines today: leave the block out and centre the rest.

## 2. Team: the list on the left

Per coworker: face, name, right-hand time, second line.

| State | Second line | Colour |
|---|---|---|
| has an ask | `Needs you` | warn |
| run `running` | `Working on it` (shimmer) | |
| last thread | first line of the last run's `summary` | muted |
| no thread | the role | muted |

More coworkers than rows: the list scrolls so that the selected one is visible. No `New coworker` row.

## 3. Team: threads

- `State` keeps per coworker: the selected `thread_id` (`None` = new thread), and per thread its loaded items.
- Tabs above the conversation: the coworker's newest three threads by `updated_at`, title = shown title cut to 24 columns, then `+` for a new one. Older threads: search. With an empty composer, `←` and `→` switch between these tabs.
- Opening a coworker selects the newest thread if it was updated in the last 24 h; otherwise a new thread. An empty thread shows the big face and starters.
- Starters, by `role_template` (field of `Mate`): `lead`: `What should we do first today?`, `Summarize what changed this week`; `analyst`: `Compare two spreadsheets`, `Find what changed in a report`; `writer`: `Draft a memo from my notes`, `Make this shorter`; `monitor`: `Watch a folder for new files`, `What changed since yesterday?`; others: `Start with a file, a folder or a question`. Clicking one fills the composer. It does not send.

**Loading a thread:** `ring_get_thread(id)` -> `runs`, sort by `turn_index`. For the newest 5 runs also `ring_get_run(run_id)` for `plan`, `delegations`, `artifacts`. Older runs show only prompt and summary. Scrolling to the top loads the details of the next 5. A thread with `active_run_id` connects to its events.

**One finished run becomes:**

1. The user's message: shown prompt.
2. One message for each delegation with status `finished`: that coworker, note `joined to {task}` with the task's first letter in lower case and cut to 60 columns, text `report.summary`, then up to 5 `report.findings` as bullets (`claim`). Status `failed`: text `Could not finish this part.` plus `report.error.message` if present.
3. The coworker's answer: `summary`. File chips: `artifacts` (file name of `path`), at most 6, then `+{n}`. Then the folded line `{n} steps · {k} files saved · {duration}`, leaving out zeros. Unfolded: the plan's step titles with their signs.
4. Status `failed`: `This did not work: {summary}` in `bad`, and a button `Try again`, which sends the same prompt again. `cancelled`: `You stopped this.` `interrupted`: `This was cut off.` and a button `Continue` (`ring_resume_run`).

`Undo` as a link after the folded line when `undoable` is above 0: calls `ring_list_undo`, takes the newest entry with this `run_id`, then `ring_undo`. Toasts as in order 03, section 4.

## 4. A running job

Sending:

```
RingStartRunRequest {
  prompt: if who != "lead" && !text.contains('@') { "@{id} {text}" } else { text },     // same as the GUI, so both see the same owner
  bot_id: Some(who) unless "lead", thread_id: the selected thread, attachments, client: "tui",
  mode: DryRun after /dry on, else Run, auto_approve: Safe with --yes, else None, model_id: data.model, enable_thinking: false }
```

- A message that starts with `@id` or `@name` of a coworker goes to that coworker's thread, without that word.
- `@file`: every `@{name}` that equals a `data.files` name becomes an attachment (`vpath`) and stays in the text. At most 10.
- Show the user's message at once, before the daemon answers. If starting fails: keep the text in the composer, remove the message, toast the error.
- Events: `ring_stream_events_supervised`, as `start_watcher` in `shell/app.rs` does, but one watcher per running thread, at most 4. Switching rooms keeps them.

| Event | Effect |
|---|---|
| `plan` | show the plan (`plan.steps`: `title`, `agent`, `status`, `tier`). A step whose tier is `confirm` or `strict` shows `asks you first`. A step by another coworker shows their name |
| `step_started` | that step is live; the line beside the name becomes its title |
| `step_result` | `done` `✓`, `failed` `×`, `skipped*` `–`, `denied` `–` |
| `delegation` `started` | that coworker joins with their note; the text is a shimmer `Working on it` |
| `delegation` `finished`, `failed` | as in section 3, point 2 |
| `token` with `draft: true` | add `delta` to the answer, with the fade |
| `token` with `draft: false` | replace the whole answer with `delta` |
| `reply` | replace the whole answer with `text_md`; `citations` with kind `file` become chips (`label`) |
| `approval_required` | ask for a refresh; show the card when the approval is in `data.asks` |
| `approval_resolved` | the card becomes one line: `✓ You allowed this` or `– You said no` |
| `artifact` | add a chip |
| `undo_available` | show `Undo` on the folded line |
| `notify` | toast `title` |
| `steer_applied` | mark that note as read, see below |
| `done` | finish: reload this run with `ring_get_run`, stop the watcher |
| `error` | the failed form of section 3 |
| `Gap`, `Snapshot`, `InstanceReset` | reload the run with `ring_get_run`; show nothing |
| `thinking`, `route`, `checkpoint`, `verifier`, `tool_call`, `tool_result`, `card`, `inbox_item`, `run_started`, `run_control`, anything else | show nothing |

Before the first plan or token: face, name and shimmer `Working on it`; after 5 s also the seconds. The shown answer grows at 75 characters a second, faster when it lags more than 400 behind, so bursts look calm. Reduced motion: no fade.

**Writing while they work** (`status` `running` or `waiting_approval`, same coworker, no other `@`): not a new run. Call `ring_steer_run(run_id, "note", Some(text))`. Over 500 characters: `Keep it under 500 characters while {name} is working.` and the text stays. Show the text as the user's message with the small line `{name} reads this at the next step`. On `steer_applied` with that note the line disappears. When the run ends and a note was never applied: send it as the next message in the same thread and toast `{name} was already finishing, so this is next.` Compare notes after trimming; if the daemon changed the text by redaction, match by order.

`ctrl x`: `ring_cancel_run`. Toast `Stopping {name}…`, then `Stopped.` when `done` arrives.

## 5. The card in the thread

Drawn under the message of the coworker who asked, from the `Ask`:

```
▌ {title}
▌ {note}
▌ {up to 4 detail lines}
▌ [Allow  ctrl y]  [Not now  ctrl n]        email: [Send  type /send]  [Keep draft  ctrl n]
```

Detail lines: `inbox::detail_lines(ask, width)` from order 05. Until 05 is merged use title and note only; the orchestrator connects them.
Set `shown_card` only when the button row and the title are inside the visible part of the conversation. `reveal`: scroll to the end.
A strict or email card in the thread shows `Read it in Inbox` as a link instead of the details, and `/send` works only in Inbox, where the whole draft is on screen.

## 6. Details panel (`F2`, 130 columns and wider)

| Block | From |
|---|---|
| Face, name, role | crew |
| `Files here` | `ring_thread_files(thread)`; at most 6; right side `read` or `made` (`role` `produced`) |
| `Runs on a schedule` | routines of this coworker, right side: next run |
| `Allowed to` | from the coworker's `ring_tools`: `Read documents` yes; `Change files`, `asks`; `Send email`, `type /send`. Leave out what they do not have. For `lead`, whose list is empty: `Plan and hand out work` |
| `Memory` | `get_memory_v2(Some(id))` -> `stats.coworker_chars`, `coworker_cap`: `{a} of {b} characters` |

Leave out `Learned here`: the daemon does not record what was learned in a thread. Under 130 columns `F2` shows the panel over the right side of the conversation until `F2` or `esc`.

## 7. Tests

1. `history_becomes_messages`: thread JSON with two runs, one delegation finished, one failed, artifacts, undo.
2. `live_run_from_events`: feed the whole event table in order; check the text on the canvas after each; none of `run_`, `stp_`, tool names or `thinking` text ever appears.
3. `tokens_draft_then_final_then_reply`.
4. `message_to_a_working_coworker_steers`: the effect is `steer`, not `start`.
5. `unread_note_becomes_the_next_message`, and `applied_note_does_not`.
6. `long_note_is_refused_and_kept`.
7. `handoff_with_at_opens_the_other_thread`.
8. `owner_rule_matches_the_gui`: titles `@analyst x`, `ask @Analyst`, `@nobody x`, none.
9. `failed_start_keeps_the_text`.
10. `card_scrolled_away_cannot_be_allowed` (S4), `card_under_600ms_ignores_keys` (S5), `home_never_decides`.
11. `stream_restart_reloads_the_run`.
12. The size and mode grid of 00 section 8 for both rooms, with an empty, a long (200 messages) and a running thread.

**Manual (orchestrator), with a real model:** hand Ring a job that needs Analyst; Analyst joins and reports; send a note while it works and see it used.
