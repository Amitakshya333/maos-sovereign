# Order 07: Library, Routines, System

Files: `desk/rooms/{library,routines,system}.rs`, `tests/desk_rooms_tests.rs`. Port `split` (Library part), `graph`, `routines`, `overview`, and the Models, Activity and Settings parts of `lists` and `data.mjs`.
Compare with `--shot library`, `routines`, `system` at 152x42, 100x30, 80x24.

## 1. Library

**Vault**
- List: `get_vault_tree(None)`. One group per scope, name `Company` for `_company`, otherwise the scope id with a capital first letter. Rows: notes with `date` first, newest first, then the others by title. Title = `title`, else the file name without `.md`. Right: the date as `12 Dec`. Second line: `{n} items to check` in `warn` when `anomaly_count` above 0, else up to 3 tags.
- Detail: `get_vault_note(path)` -> `doc(content_md)`, without the front matter. Links `[[x]]` are underlined; a click opens the entry in `resolved_links`; a link that is not resolved is `muted` and does nothing.
- Right column at 126 and more: `Linked from` (`get_vault_backlinks`), `Links to` (`links`), `Tags`, `Who can see this` = the scope name.
- `ctrl g`: `get_vault_graph(None)`. Place the nodes in Rust, once, when the data arrives: start on a circle in id order, then 200 rounds of: repel all pairs `0.02 / d²`, pull edges `(d − 0.18) × 0.1`, pull to the centre `0.01`, clamp to 0..1. No random numbers. At most 60 nodes by `degree`; more: `Showing the 60 most linked notes of {n}.` Labels for the 12 with the highest degree and for the selected one; skip a label that would cover another. `↑ ↓` select along the list, enter opens the note. Node colour = scope: `accent_text` for company, `info` for others.
- Typing `/` with an empty composer filters the list; enter in that filter also calls `search_vault(query, None, 30)` and shows `Found` as the first group with `snippet`.
- Composer: `Ask a coworker about this note…`. Sends to Librarian if the crew has `librarian`, else Ring: `About the note “{title}” ({path}): {text}`.
- Empty: `No notes yet. MAOS writes one for each day it works with your files.`

**Files**: `ring_list_files(Some(200), None)`. Groups `Made here` (`role` `produced`) and `Read here` (others). Right: `kind`. Detail: name, `kind`, the thread it belongs to as a link. With an `artifact_id`: `fetch_artifact_preview(id, 4000)` as text; `truncated`: `This is the start of the file.` Actions: `o` opens the file with the system's program, only when `data.local` and the path exists; `s` saves a copy with `download_artifact` into the Downloads folder without overwriting: `name (2).xlsx`. Toast: `Saved to {path}`. Show no dates: the daemon has no real one for these files.
Start files with `rundll32 url.dll,FileProtocolHandler {path}` on Windows, `open` on macOS, `xdg-open` on Linux, as separate arguments, never through a shell. Refuse `exe com bat cmd ps1 vbs js msi scr lnk url reg hta sh`: `Programs are not opened from here.`

**Evidence**: the current view shows nothing because no code loads data. Real source: `search_kb(query, 30, None)`. The room opens with an input: `What do you want to prove?` Rows: file name of `source_path`, right `p. {page}`, second line = first line of `text`. `requires_review`: `Check this one by eye` in `warn`. Detail: file, page, then `text`. No request before the user typed something. No match: `Nothing in your files about this.`

**Memory**: `get_memory_v2(None)` for `about_me` -> group `About you`; for the selected coworker `get_memory_v2(Some(id))` -> `coworker_memory.always` and `.relevant` -> group `{name} remembers`. The current app reads a field `entries` that does not exist. Row: `value`; second line: `kind`, ` · until {date}` with `expires_at`. Above the groups a `meter`: `{chars} of {cap} characters`. `d` forgets the selected one: first press `Press d again to forget this.`, second within 3 s calls `delete_memory_v2(id, target)`, then toast `Forgotten.` `target` is the word `about_me` for the first group and the word `coworker` for the second. Any other value is refused.

## 2. Routines

- `list_routines(None)`, sorted by `next_run_at`, paused ones last. Row: face, `title_sentence`, `sentence(schedule)`, state.

| Schedule | Sentence |
|---|---|
| `every 30m` | `Every 30 minutes` (`s` seconds, `m` minutes, `h` hours; `1h`: `Every hour`) |
| `daily 06:00` | `Every day at {local time}` |
| `weekdays 06:00` | `Weekdays at {local time}` |
| `mondays 06:00` | `Mondays at {local time}` |
| `at …` | `Once, 3 Jan at 14:00` |
| other | the text itself |

**The daemon counts in UTC.** Convert to local time. If that moves the day (for example Mondays 20:00 UTC in India is Tuesday 01:30), show the local day; for `weekdays` with a moved day: `Weekdays at 20:00 UTC`.

The first row that fits wins.

| State | When | Colour |
|---|---|---|
| `working` | `running_since` is set | accent_text |
| `needs you` | an entry in `data.asks` has the same `thread_id` as this routine | warn |
| `stopped after {fail_count} failures` | `enabled == false` and `last_status == "failed"`: the daemon switched it off | bad |
| `failed` | `last_status == "failed"`, plus `{fail_count} times` when above 1. The only other value is `done` | bad |
| `paused` | `enabled == false` | info |
| `next` | otherwise, plus the local time or day | muted |

- **Week** (90 columns and wider): columns Monday to Sunday of this week in local time, as in the prototype. Compute the times from `schedule`; `every …` shorter than 6 hours is not drawn in the grid but as a line under the list: `Runs all day: {n}`. Hours 7 to 19; earlier or later runs appear as one line at the top or bottom edge: `06:00 {title}`. Two at the same time share the column width; more than two: `+{n}`.
- **List**: with the last 5 runs of the selected routine below it (`list_routine_runs(id, 5)`): sign, `ago`, `summary` or `error`.
- `space`: `patch_routine(id, { enabled })`; the row changes at once and goes back if the call fails. `ctrl r`: `run_routine_now(id)`; toast `{name} is on it.` `d` twice: `delete_routine`, same words as Memory: `Press d again to delete this routine.` Then `Deleted.`
- `n` new routine: opens Team with that coworker and the composer filled with `Every Monday at 9:00, `. The daemon turns such sentences into a routine through a proposal the user allows. No form.
- Enter: opens the routine's thread, if it has one.
- Empty: `Nothing runs on a schedule yet. Press n to describe one.`

## 3. System

**Overview**, as `overview`, with real numbers. Never show a number you do not have; leave the block out.
- Heading, by net status: `Clean` `Nothing has left this machine.`; `LanScoped` `Only your own network is connected.`; `Violation` `Something connected to the outside.` in `bad`, then the entries, at most 5; `MonitorError` `The network check is not running.` in `warn`. Beside it: `checked {n} seconds ago`, from `ok_at`.
- Diagram: the count at the end is the number of external connections in the net status. The moving line runs only while a run is active.
- Video memory: `vram_used_mb`, `vram_total_mb` from `fetch_status`. One segment with the resident model's name, and the free part. The daemon does not report the context share: leave that segment out.
- Audit: `verify_audit` at the first visit and with enter: `ok`: `intact, {checked_events} records`; `Tampered`: `broken: {error}` in `bad`; `KeyMissing`: `cannot be checked, the key is missing` in `warn`; `IoError`: `cannot be read`. Then the 5 newest records from `fetch_audit(checked_events.saturating_sub(2000))`. Never call `fetch_audit(0)`: the log can be very large.
- Activity: those up to 2,000 records of the last 24 hours, per hour and row: `ring_run_*` Runs; `ring_step_*`, `agent_tool_*` Tools; `*approval*`, `ring_policy_denied` Approvals; `ring_memory_*` Memory; `kb_*`, `vault_*`, `discovery_*` Vault; `code_*` Code. The event's name is `event.kind`; if it is missing, `event.type`. The current app reads only `type`, so it shows almost nothing. If the oldest record of the 2,000 is younger than 24 h: the heading says `Activity, last {n} hours`.
- Runs today: as in the prototype, from `data.runs`, `{duration}` on the right.

**Models**: `fetch_models`. Row: id, `{size} GB`, role in words, `loaded` for the resident one, `missing: {missing_reason}` in `warn`. Enter: `load_model(id)` after `Load {id}? It replaces {resident}. enter yes, esc no`. While a run is active: `Wait until the work is done, then load another model.`

**Activity**: the same records as a list, newest first: time, sentence, `seq`, first 8 of `hash`. The sentence = the kind with spaces and a capital first letter. Detail: the JSON, pretty, sanitized; values of keys that contain `token`, `secret`, `password`, `key` as `hidden`. Filter with `/`.

**Settings**: rows with `← →` to change; saved with `terminal_prefs::update_field_atomic`.

| Row | Values |
|---|---|
| Theme | Dark, Light, High contrast |
| Coworker faces | Automatic, Smooth, Simple, Initials |
| Motion | Automatic, Full, Reduced |
| Density | Comfortable, Compact: compact removes the empty line between list rows |
| Mouse | On, Off |

A row whose value is overridden by an environment variable or a command-line option says `set by {name}` and cannot be changed. Below, read only: daemon address, version, folder of the preferences file. Nothing here changes `sovereign.toml`.
`← →` switch tabs only when no setting row is selected; `tab` always switches tabs.

## 4. Tests

1. `memory_reads_the_real_shape`, `activity_reads_kind`, `evidence_searches_only_on_request`.
2. `schedules_in_local_time`: UTC+05:30 and UTC−08:00, a moved day, `weekdays` with a moved day, `every 1h`, an unknown text. Pass the offset in; do not read it from the computer.
3. `pause_goes_back_when_the_daemon_refuses`.
4. `forget_and_delete_need_two_presses`; a move of the selection between them cancels.
5. `trust_text_matches_net_status`: all five states; `Nothing has left this machine.` only for `Clean`.
6. `graph_is_the_same_every_time`; 0, 1, 60 and 500 nodes.
7. `never_asks_for_the_whole_audit_log`.
8. `programs_are_not_opened`, `opening_uses_no_shell`, `saving_never_overwrites`.
9. `secrets_are_hidden_in_activity`.
10. `overridden_setting_is_locked`.
11. The size and mode grid of 00 section 8 for every tab, with empty, loading, error and full data (500 rows).
