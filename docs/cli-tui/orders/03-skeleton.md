# Order 03: skeleton

After this order the new app starts, connects, shows the top bar, all six rooms (empty), search, help and themes, and every type the rooms need exists. Orders 04 to 07 then work at the same time without touching your files.

Prototype functions to port: `createApp` state, `go`, `popItems`, `inputLines`, `composer`, `topbar`, `hints`, `mascot`, `poke`, `quip`, `asleep`, `palette`, `overlay` (search, help), `render`, `key`, `edit`, `wordLeft`, `paste`, `click`, `wheel`. Do not port `make` (new coworker).

## 1. `msg.rs`

```rust
pub enum Room { Home, Team, Code, Inbox, Routines, Library, System }   // this order everywhere
pub enum Key { Char(char), Enter, NewLine, Tab, BackTab, Esc, Backspace, Delete, DeleteWord, Up, Down, Left, Right, Home, End, PgUp, PgDn,
               Ctrl(char), CtrlUp, CtrlDown, CtrlLeft, Alt(char), F(u8) }
pub fn key_from(ev: &KeyEvent) -> Option<Key>;
pub enum Overlay { Search, Models, Help }
pub enum Tone { Ok, Warn, Info }

pub enum Act {                       // what a click does
    Go(Room), Tab(Room, usize), Talk(String), Open(Overlay), CloseOverlay, PickResult(usize), PickPopup(usize),
    Allow, Deny, SayTypeSend, ScrollTo(i32), ScrollEnd, Poke(String), Select(usize), Nothing,
    Home(rooms::home::Act), Team(rooms::team::Act), Code(rooms::code::Act), Inbox(rooms::inbox::Act),
    Library(rooms::library::Act), Routines(rooms::routines::Act), System(rooms::system::Act), Dive(dive::Act),
}
pub enum Fx {                        // work for net.rs
    Core(CoreFx), Team(rooms::team::Fx), Code(..), Inbox(..), Library(..), Routines(..), System(..), Dive(dive::Fx),
}
pub enum Msg {
    Core(CoreMsg), Team(rooms::team::Msg), Code(..), Inbox(..), Library(..), Routines(..), System(..), Dive(dive::Msg),
    Toast(Tone, String),
}
pub enum CoreFx { Refresh, RefreshSlow, Decide(Decision), SaveTheme(ThemeId), SavePref(&'static str, String), Undo, CancelRun(String), CheckAudit, Bell }
```

`key_from`:

| Event | Key |
|---|---|
| ctrl and alt together with a character | `Char` (AltGr) |
| `Enter` with shift or alt, or ctrl+j | `NewLine` |
| ctrl+w, ctrl+backspace, ctrl+h, alt+backspace | `DeleteWord` |
| ctrl+`\`, and ctrl+`4` (what Unix sends for it) | `Ctrl('\\')` |
| ctrl+letter | `Ctrl(lower case)` |
| Release events | `None` |

## 2. `state.rs`

```rust
pub struct DeskState {
    pub now: f64, pub size: (i32, i32), pub still: bool, pub look: Look, pub theme: ThemeId, pub tones: Tones,
    pub faces: Faces, pub face_set: FaceSet,
    pub room: Room, pub tab: [usize; 7], pub who: String, pub scroll: i32, pub open: bool,   // open: narrow detail is showing
    pub text: String, pub cur: usize, pub pasted: bool, pub completed: bool, pub pop: usize, pub hist: Vec<String>, pub hist_at: Option<usize>,
    pub drafts: HashMap<String, Draft>,
    pub overlay: Option<Overlay>, pub query: String, pub result: usize,
    pub toast: Option<Toast>, pub side: bool, pub details: bool, pub mouse: bool, pub quit: bool,
    pub life: Life,                       // poke, gaze, woke, woke0, size per coworker
    pub shown_card: Option<String>,       // set by render, see S4
    pub first_seen: HashMap<String, f64>, // approval id -> when its buttons were first drawn
    pub popup: Option<Popup>,             // set by the composer, drawn last
    pub data: Shared,
    pub home: rooms::home::State, pub team: rooms::team::State, pub code: .., pub inbox: .., pub library: .., pub routines: .., pub system: .., pub dive: dive::State,
}
pub struct Shared {
    pub conn: Conn, pub loaded: bool, pub ok_at: Option<f64>, pub ring_on: bool, pub local: bool,
    pub status: StatusSnapshot, pub net: Option<NetStatus>,   // the full value from DaemonStatusInfo; StatusSnapshot keeps only a label
    pub crew: Vec<Mate>, pub asks: Vec<Ask>, pub fyi: Vec<InboxRow>, pub runs: Vec<RunRow>, pub threads: Vec<ThreadRow>,
    pub routines: Vec<RoutineRow>, pub models: Vec<ModelRow>, pub model: Option<String>, pub files: Vec<FileRow>, pub last_seen: Option<String>,
}
pub enum Conn { Loading, Connected, Reconnecting, Down(String) }
```

`text` is edited by character index (`cur`), never by byte.

## 3. `rows.rs`: daemon data, exactly

Parse leniently: a missing field becomes empty, a wrong type is skipped, one bad row never drops the others. Sanitize here (00, rule 4). Each struct gets one test with real-looking JSON and one with `{}`.

| Struct | Call | Fields (JSON name when different) |
|---|---|---|
| `Mate` | `fetch_bots` | `id`, `name`, `role` (= `description`), `role_template`, `ring_tools`; `looks` = `face::looks_for(id)`, not from the daemon. Show `lead` as `Ring`, always first. Then the API order. Add `Mate { id: "dive", name: "Dive", role: "Uses this computer for you." }` last when `data.local` and `dive_status().enabled` |
| `RunRow` | `ring_list_runs(50, None)` | `run_id`, `thread_id`, `prompt`, `status`, `stage`, `created_at`, `finished_at`, `summary`, `undoable` (array; keep the count) |
| `ThreadRow` | `ring_list_threads(100, None, None)` | `thread_id`, `title`, `active_run_id`, `waiting_approval`, `run_count`, `updated_at`, `pinned`, `archived` (skip archived), `who` |
| `InboxRow` | `list_inbox(None, 100)` | `item_id`, `tab`, `source`, `thread_id`, `run_id`, `routine_id`, `title`, `summary`, `created_at`, `resolved_at`, `approval_id` (= `ref_json.approval_id`) |
| `RoutineRow` | `list_routines(None)` | `id`, `bot_id`, `title_sentence`, `schedule`, `enabled`, `fail_count`, `thread_id`, `last_run_at`, `last_status`, `next_run_at`, `running_since` |
| `ModelRow` | `fetch_models` | `id`, `resident`, `size_bytes`, `available`, `missing_reason` |
| `FileRow` | `ring_list_files(Some(200), None)` | `id`, `name`, `kind`, `vpath`, `role`, `artifact_id`, `thread_id`. Ignore `created_at`: for produced files the daemon sends the current time |

**Whose thread is it?** The daemon does not store it. Use the GUI's rule (`inferCoworkerIdForThread`): the first `@word` in the title that equals a coworker's id or name, ignoring case; otherwise `lead`. A run belongs to its thread's coworker; without a thread, apply the rule to its `prompt`.
**Shown text of a prompt or title:** remove one leading `@id ` or `@name `.

**`Ask`: one thing that needs the user.**

```rust
pub struct Ask { pub id: String, pub card: Option<BoundApprovalCard>, pub kind: AskKind, pub who: String, pub title: String, pub note: String,
                 pub item_id: Option<String>, pub run_id: Option<String>, pub thread_id: Option<String>, pub at: Option<String> }
pub enum AskKind { Email, Files, Memory, Undo, Step, Edit, Command, DiveRun, DiveAction, Message }
```

Build the list like this, oldest first:

1. For each approval from `fetch_approvals`: `card = BoundApprovalCard::from_request`. Join the inbox row whose `approval_id` equals it.
2. For each inbox row with `tab == "needs_you"`, no `resolved_at` and no `approval_id`: kind `Message`, `id = item_id`, no card.
3. An inbox row whose `approval_id` is no longer in the approvals is skipped.

| Kind | When | Title | Note |
|---|---|---|---|
| `Email` | `card.is_email_send` | `Send “{subject}” to {first recipient}`, plus ` and {n} more` | `Leaves this device` |
| `Files` | `preview.kind == "file_ops"` | `Move {counts.move} files`; if `move` is 0, `Change {number of ops} files` | `Can be undone` |
| `Memory` | `preview.kind == "memory"` | `Remember {n} things` (`Remember one thing`) | `Stays on this device` |
| `Undo` | `preview.kind == "undo"` | `Undo “{label}”` | `{op_count} changes go back` |
| `Edit` | tool `code.edit` | `Change {file name}`; when `create`, `Create {file name}` | the folder |
| `Command` | tool `code.run` | `Run {argv joined by spaces}` | `Runs with your rights` |
| `DiveRun` | tool `dive_run` | `Let Dive use {target_app}` | by `mode`: `dry_run` `Only shows what it would do`; `background` `Works without your mouse`; `drive` `Uses your mouse and keyboard` |
| `DiveAction` | tool `dive_action` | `summary` | `In {target_app}` |
| `Step` | anything else | the card's summary, or the inbox title | `Asks because it changes something` |
| `Message` | rule 2 | inbox title | inbox summary |

`who`: inbox thread -> its coworker; else `routine_id` -> that routine's `bot_id`; `Edit` and `Command` -> `engineer` if the crew has it, else `lead`; Dive kinds -> `dive`; else `lead`.

`pub fn ago(at: &str, now: DateTime<Utc>) -> String`: `now` (under 60 s), `8m`, `3h`, `2d`, then `12 Dec`. `pub fn clock(at: &str) -> String`: local `HH:MM`. Every time on screen is the computer's local time.

## 4. `net.rs`

`pub fn run(fx: Fx, ctx: &Ctx)` where `Ctx { client: DaemonClient, tx: UnboundedSender<Msg>, prefs_path: PathBuf, gate: Arc<Semaphore> }`. It spawns a task and returns at once. `gate` allows 6 requests at the same time; event streams do not take a permit. Room effects are passed to `rooms::<room>::run(fx, ctx)`, which the room owns.

| When | Calls |
|---|---|
| start, then every 2 s after the previous one finished | `fetch_health`, `fetch_status`, `fetch_approvals`, `list_inbox`, `ring_list_runs` |
| start, every 30 s, and after any decision or finished run | `fetch_bots`, `ring_list_threads`, `list_routines`, `fetch_models`, `ring_list_files`, `dive_status`, `ring_config` |

- Both polls send one `CoreMsg` with whatever succeeded, and the error of whatever did not. Old data stays on screen.
- `ring_config` returning `None` means Ring is off: `ring_on = false`, skip the ring calls.
- `Conn`: health fails once -> `Reconnecting`; three times in a row -> `Down(message)`; health answers -> `Connected`.
- `Decide`: do exactly what `ShellCommand::SubmitApproval` does in `shell/app.rs`, including the fetch before allowing (S6). Move that logic into a function `pub(crate) async fn submit_decision(client, &ResolvedApprovalAction) -> Result<(), String>` in `net.rs`; leave the old copy alone. Always use `decide_approval`: it answers `approval_not_found` when the approval has gone, and the daemon then closes the inbox item itself. Do not use `resolve_inbox_item` for approvals: it answers OK even when the approval had gone. Kind `Message` has no approval: `ctrl n` calls `resolve_inbox_item` with `dismiss`, and `ctrl y` says `Write an answer below, or press ctrl n to clear it.` Never send `approve_always`.
- `Undo`: `ring_list_undo`, newest first by `created_at`, then `ring_undo`. Toasts: `Undone. {undone} changes went back.` / `There is nothing to undo.` / `{n} changes could not be undone. Look in System, Activity.`

## 5. `app.rs`: `pub async fn run_desk(cfg: SovereignConfig, opts: ShellOptions) -> Result<()>`

Copy the start and shutdown of `run_tui_shell` (TTY check, prefs, `connect_or_start`, guard, embedded daemon). Changes:

- **First paint before connecting.** Enter the terminal, draw Home in its loading state, connect in a task. The owner sees the app within 200 ms. If connecting fails: `Conn::Down`.
- **Mouse.** Unix: write `ESC[?1000h ESC[?1006h` yourself, not `EnableMouseCapture`, which also turns on hover and breaks copying. Windows: `EnableMouseCapture`, because `crossterm` reads Windows mouse events only that way; `input_reader` already drops the hover events. `F3` turns capture off and on. The guard always turns it off.
- **Paste.** Unix: `EnableBracketedPaste`. Windows: do not enable it; `input_reader` finds pastes.
- **Frames.** Draw only when something changed or a timer is due. Wrap each draw in `BeginSynchronizedUpdate` / `EndSynchronizedUpdate`.
- **Panic.** Install a panic hook that restores the terminal first, then prints the panic.

```rust
/// Milliseconds until the next frame when nothing happens.
pub fn next_frame_ms(s: &DeskState) -> u64
```

| Situation | ms |
|---|---|
| a visible coworker is working, text is fading in, a hop or size change runs, a toast is showing, a Dive countdown runs, the vault graph opens | 40 |
| awake (a key or click in the last 45 s) and faces are visible | 125 |
| otherwise | 1000 |
| reduced motion (`still`) | 1000, or 250 while a spinner, stream or countdown is visible |

The select loop: input first, then messages, then the timer. Take all waiting input and messages before drawing once.

## 6. `render`

`pub fn render(s: &mut DeskState, w: i32, h: i32) -> Canvas<Act>`, in the prototype's order: too small -> room -> popup -> top bar edge -> top bar -> Dive panel -> overlay. At the start set `shown_card = None` and `popup = None`. At the end: if `shown_card` is set and new, record `first_seen`; forget ids that are no longer in `asks`. When an overlay is open, `shown_card` is `None`.

Under 60 x 18: the face and `Make this pane at least 60 × 18`.

## 7. `chrome.rs`

`topbar`, `island`, `hints`, `composer`, `draw_popup`, `mascot`, `quip`.

**Top bar, right side** (JS `trust`). Read `data.net`, not `status.net_label`. The words must be true:

| Status | Wide (128+) | Medium (64+) | Dot |
|---|---|---|---|
| net `Clean`, `audit_ok` | `on this device · 0 external · audited` | `0 external` | ok |
| net `Clean`, audit not ok | `on this device · 0 external · audit broken` | `audit broken` | bad |
| `LanScoped(n)` | `your network · {n} connections` | `your network` | warn |
| `Violation` | `external connection found` | same | bad |
| `MonitorError`, or never loaded | `network not checked` | `not checked` | muted |

Video memory at 140+: `{used}/{total} GB` with one decimal. Leave it out when `vram_total_mb` is missing or 0.

**Island, by priority:** 1. toast (3.2 s; warnings 6 s). 2. `The daemon is not running. ctrl r tries again.` 3. `Reconnecting…` 4. an ask that arrived while you were elsewhere, for 6 s: `{name} needs you`; clicking opens it. 5. somebody working whose thread is not on screen: `{name} is working`, or `{n} coworkers are working`. 6. last good answer older than 10 s: `Last update {n}s ago`. The terminal bell rings for 4 only when `opts.bell_on_approval`.

**Composer:** as in the prototype, including the right-hand text `enter send` / `ctrl x stop`. The model name shows `Auto · {resident model}` or the chosen model. If nothing is loaded: `Auto`. When Ring is off: the composer is muted, takes no text and shows `Ring is turned off in sovereign.toml.`

**Popup:** `@` lists coworkers, then `data.files` by name, at most 8. `/` lists the room's commands below. Completing `/send` leaves the text as typed and sets `completed = true`, which blocks sending like a paste (S2). `pasted` and `completed` clear only when the text becomes empty.

| Room | Commands |
|---|---|
| Home, Team | `/new` Start a new thread · `/undo` Undo the last change · `/model` Pick a model · `/dry on`, `/dry off` Show what would happen, change nothing · `/stop` Stop the current work |
| Code | `/new` Start a clean session · `/run` Run a command here · `/test` Run the tests · `/explain` Explain the open file · `/fix` Fix the current problems |
| Inbox | `/send` Send the email you are looking at · `/undo` Undo the last change |
| everywhere, not listed | `/quit`, `/help`, `/theme dark`, `/theme light`, `/theme high-contrast` |

`/dry on` shows `dry run` in `warn` after the model name until `/dry off`. An unknown command is not sent: `There is no command {word}. Type / to see them.` The current app sent it to the model; that was wrong. Text like `/home/me/file` (a second `/`) is a message.

**Quips:** use `QUIPS` from `data.mjs` with `ring` -> `lead`, `writer` -> `doc-writer`, `monitor` -> `inspector`. `engineer`: `Let me run it and see.`, `Tested twice.`, `I will isolate it.` Any other id: `Ready.`, `What do you need?`, `On it when you are.`

## 8. `input.rs`

Port `key` in the same order of checks. Differences:

| Key | Decision |
|---|---|
| `ctrl c` | text in the composer: clear it. Otherwise: first press shows `Press ctrl c again to leave.`, second within 2 s quits. Work in the daemon goes on |
| `ctrl q` | quits at once |
| `ctrl k` | search |
| `ctrl p` | in Code: search limited to files. Elsewhere: search |
| `ctrl r` | refresh both polls; in Routines run the selected routine now |
| `F3` | mouse off or on, with the prototype's two sentences |
| `ctrl x` | stops the run of the thread on screen, or the running Code turn. Never quits |
| `ctrl y`, `ctrl n` | `decide(true)`, `decide(false)`, below |

First offer the key to the overlay, then to `dive::key`, then the global keys, then the popup, then `rooms::<room>::key` (returns `None` when it does not use the key), then the composer.

```rust
pub fn decide(s: &mut DeskState, yes: bool) -> Vec<Fx>
```

1. `conn != Connected` -> S7 sentence, nothing else.
2. The target is the Dive ask if the Dive panel shows one, otherwise the room's current ask: `rooms::<room>::ask(s) -> Option<String>` (approval id).
3. No target: `Nothing here is waiting for you.`
4. `shown_card != Some(target)`: call `rooms::<room>::reveal(s, &target)`, say `Here is what it is asking. Decide again.`, stop.
5. `now - first_seen[target] < 0.6`: ignore silently.
6. `yes` and (`is_email_send` or tier `Strict`): `Email leaves this device. Type /send to confirm.` For strict cards that are not email: `This needs more than a key. Type /send to confirm.`
7. `yes` and `policy_violations` not empty: `Blocked by policy: {first violation}`.
8. Otherwise mark the ask as sending (buttons become `Sending…`, S5 for repeats), and return `CoreFx::Decide`.

`/send` in any room: `pasted || completed` -> `Pasting cannot send an email. Type /send yourself.`; then the same steps 1 to 5 and 7, then `ApprovalBindingState::resolve_send_command` semantics: bind to the id and `draft_sha256` of the card **as it was drawn**. If the draft changed since the frame in which it was drawn: `The draft changed. Read it again, then type /send.`

## 9. Search (`ctrl k`)

Items in this order when the query is empty: rooms, tabs, coworkers, actions. With a query add threads (title), files (name), runs of today (prompt). At most 14 rows. Matching: every word of the query occurs in `label + kind`, ignoring case; labels that start with the query come first; then the order above.

Actions: `Ask Dive to use this computer` (only when local and enabled), `Vault graph`, `Switch theme`, `Undo the last change`, `Check the audit chain`, `Show all keys`, `Leave`.
Enter without a match sends the query to Ring as a new message. `Models` overlay: `Auto` first (`picks for you`), then models with `available`; right side `{size} GB`, plus `  loaded` for the resident one. Choosing one sets `data.model`; `Auto` is `None`. It is kept for this session only.

Help: port `KEYS`, replace `alt enter` by `ctrl j`, add `ctrl r` `refresh`, `ctrl c` `clear, then leave`, and in *See* `F6` `type in the Code terminal`.

## 10. Rooms: the interface the other orders fill in

Every `rooms/*.rs` exports these. Create each file with an empty implementation that draws its tabs and one centred line, `Loading…`:

```rust
pub struct State; pub enum Act; pub enum Fx; pub enum Msg;            // real contents come with the room's order
pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState);
pub fn enter(s: &mut DeskState) -> Vec<msg::Fx>;                      // the room or one of its tabs opened
pub fn poll(s: &mut DeskState) -> Vec<msg::Fx>;                       // every 2 s while visible
pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>>;       // None = not mine
pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx>;
pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx>;
pub fn submit(s: &mut DeskState, text: String) -> Vec<msg::Fx>;       // Enter in the composer; commands were handled before
pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx>;
pub fn ask(s: &DeskState) -> Option<String>;
pub fn reveal(s: &mut DeskState, id: &str);
pub fn can_type(s: &DeskState) -> bool;
pub fn place(s: &DeskState) -> String;                                // key for drafts
pub async fn run(fx: Fx, ctx: Ctx);
```

`dive.rs` exports the same without `can_type` and `place`. Tabs: Inbox `Queue Mail Contacts`; Library `Vault Files Evidence Memory`; System `Overview Models Activity Settings`; Routines `Week List`.
`pub fn start_message(s: &mut DeskState, who: &str, text: String) -> Vec<Fx>` in `rooms/mod.rs`: goes to Team with that coworker and calls `team::submit`. Home, Inbox, Library and search use it.

## 11. Settings and start

- `terminal_prefs.rs`: add `faces: FacePref { Auto, Smooth, Simple, Initials }` (default `Auto`, key `faces`, words in snake case) and `last_seen_at: Option<String>` (written on quit, RFC 3339 UTC, not settable by key). Both `#[serde(default)]`, so old files still load. Extend the "valid" list in the error text.
- `main.rs`, `Commands::Tui`: if `classic` -> unchanged. Else if env `MAOS_DESK` is `1` -> `run_desk`. Else unchanged.
- `--bot` selects that coworker at start; otherwise `prefs.last_bot`; otherwise the first. Save `last_bot` on quit.

## 12. Tests (`tests/desk_shell_tests.rs`)

Use a `DeskState` with fake `Shared` data; no daemon.

1. `every_room_draws_at_every_size`: the grid of 00 section 8, both overlays, texts empty, `/`, `@` and 450 characters.
2. `every_room_is_reachable`: by `alt 1`-`6`, by `tab`, by click, by search.
3. Port the input checks from `--test` in `maos-tui.mjs`: esc clears then goes home; paste never sends; drafts stay with their place; typing in a room without a composer opens search.
4. Safety: `ctrl_y_never_sends_email`, `pasted_send_is_refused`, `completed_send_is_refused`, `decision_needs_the_card_on_screen`, `new_card_ignores_keys_for_600ms`, `no_decision_when_disconnected`, `changed_draft_asks_again`, `send_binds_to_the_drawn_draft`.
5. `submit_decision_refetches_first`: a local axum server that drops the approval between poll and decision; result is an error, and no decision request arrives.
6. `rows_survive_bad_json`, one per struct.
7. `asks_join_inbox_and_approvals`: approval with an inbox row, without one, and an inbox row whose approval has gone.
8. `unknown_command_is_not_sent`, `a_path_is_a_message`.
9. `idle_app_draws_once_a_second`: `next_frame_ms` for each row of the table in section 5.
10. `slow_daemon_does_not_block_typing`: a server that answers after 2 s; type 20 characters; the state has all of them within 100 ms.

**Manual, Windows, by the orchestrator:** in a Herdr pane, `MAOS_DESK=1`: starts under 200 ms to the first frame, click, wheel, `F3` and copy, resize, paste, `ctrl c` twice restores the terminal.
