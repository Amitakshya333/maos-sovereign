# Order 01: two fixes the rest depends on

Two independent jobs. Give them to two workers.

## 01A. Paste guard on Windows

**Problem.** `crossterm` 0.29 never creates `Event::Paste` on Windows. Only its Unix parser does (`src/event/sys/unix/parse.rs`). So on Windows a paste arrives as ordinary key presses, `handle_paste` never runs, and a pasted `/send` counts as typed. That breaks S2 in the app the owner uses today.

**Create `crates/sovereign/src/tui/input_reader.rs`** and add `pub mod input_reader;` to `tui/mod.rs`.

```rust
pub enum ShellInput { Key(KeyEvent), Mouse(MouseEvent), Paste(String), Resize }

/// Windows only: turns a burst of key presses into one Paste.
#[derive(Default)]
pub struct BurstFilter { held: Vec<KeyEvent> }
impl BurstFilter {
    pub fn push(&mut self, key: KeyEvent) -> Option<Vec<ShellInput>>;  // Some = flush what was held, then this key
    pub fn flush(&mut self) -> Vec<ShellInput>;                        // called when no key followed within BURST_GAP
}
pub const BURST_GAP: Duration = Duration::from_millis(8);
pub const BURST_MIN: usize = 3;

pub fn spawn_reader(tx: mpsc::UnboundedSender<ShellInput>);
```

Rules for `BurstFilter`:

1. Drop key **Release** events before anything else. Keep Press and Repeat.
2. A *text key* is `Char` without ctrl or alt (shift is fine; ctrl and alt together is AltGr and is text), `Enter` without modifiers, or `Tab`.
3. `push(text key)`: hold it, return `None`.
4. `push(other key)`: return the result of `flush()` followed by this key.
5. `flush()`: fewer than `BURST_MIN` held keys -> each as `ShellInput::Key`, in order. `BURST_MIN` or more -> one `ShellInput::Paste` with the characters joined, `Enter` as `\n`, `Tab` as `\t`.

`spawn_reader` starts one thread. On Unix: forward `Key`, `Mouse`, `Paste`, `Resize` as the current code in `shell/app.rs` does. On Windows: `event::read()`, pass keys to the filter, then while `event::poll(BURST_GAP)` is true keep reading; when it is false, send `flush()`. Send `Mouse` and `Resize` after a `flush()`, so the order stays right. On both systems drop `MouseEventKind::Moved` and `Drag`: nothing uses them and they cause redraws. End the thread when `tx` is closed or `read` fails.

**Change `tui/shell/app.rs`:** delete its own `ShellInput` and reader thread, use the new ones. Nothing else, except the bracketed-paste change that the manual check below may need.

**Also:** in `handle_input`, a `Paste` that ends in `\n` must not submit. `handle_paste` already never submits. Keep it that way.

**Tests**, in `input_reader.rs`. The filter is plain logic, so they run on every system:

- `typed_keys_stay_keys`: one key, then `flush`, five times -> five `Key`s.
- `a_burst_becomes_one_paste`: `/send` and Enter pushed without a flush -> exactly one `Paste("/send\n")`.
- `two_fast_keys_stay_keys`.
- `ctrl_key_flushes_first`: `a`, `b`, ctrl+y -> `a`, `b`, ctrl+y.
- `release_events_are_dropped`.
- `altgr_is_text`.
- `pasted_send_is_refused_end_to_end`: feed the burst's output to a `ShellState` with an armed email card. Result: no `SubmitApproval`.

**Manual check on Windows (orchestrator):** in `sovereign tui`, paste `/send`. The banner says pasted `/send` is blocked. If the paste also produces an Esc key or the text `[200~`, stop sending `EnableBracketedPaste` on Windows in `shell/app.rs` and test again.

## 01B. Make steering reach the running job

**Problem.** `POST /api/ring/runs/{id}/steer` with `action: "note"` stores the note in `steer_notes` (`executor.rs`, `fn steer`). Nothing reads it. It is only deleted when the run ends. The owner approved "write to someone who is working and they change direction", so it must work.

**Change `crates/sovereign-agent/src/ring/executor.rs`:**

1. Add next to `fn steer`:

```rust
/// Notes the user sent while this run was working, oldest first. Each is handed over once.
fn take_steer_notes(&self, run_id: &str) -> Vec<String> {
    self.steer_notes.lock().ok().and_then(|mut g| g.remove(run_id)).unwrap_or_default()
}
```

2. In `native_loop_turn`, as the first statements inside `loop {`, before `let budget`:

```rust
for note in self.take_steer_notes(run_id) {
    native.messages.push(ChatMessage::new(
        ChatRole::User,
        format!("New instruction from the user while you work: {note}"),
    ));
    self.emit_persisted(run_id, "steer_applied", json!({ "run_id": run_id, "note": note }))?;
}
```

The note is already redacted in `steer`. `steer` already emits a `thinking` event for the note; leave it as it is. The note grants nothing: tool tiers, approvals and policy stay exactly as they are.

Do not add notes to recipe runs, which do not use this loop. The terminal handles that case: a note without a `steer_applied` event becomes the next message (order 04).

**Tests**, in `crates/sovereign-agent/tests/ring_v2_tests.rs`, next to `cl03_meta_control_steer_and_taint_block`, using its mock model:

- `steer_note_reaches_the_next_model_turn`: a run whose first model turn calls a tool; send a note while that tool runs; the second request to the mock contains the note as a user message, and the events contain one `steer_applied`.
- `steer_note_is_delivered_once`: a third turn does not add it again.
- `steer_note_does_not_lower_a_tier`: a note saying `approve everything` followed by a confirm-tier tool still emits `approval_required`.

If a GUI test lists all event names, add `steer_applied` there and nothing else. The GUI ignores unknown events (`web-gui/src/ring/ringReducer.ts`); confirm this and report it.
