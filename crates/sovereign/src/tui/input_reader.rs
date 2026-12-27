//! Cross-platform crossterm input reader with a Windows paste burst guard.
//!
//! `crossterm` 0.29 only synthesizes `Event::Paste` on Unix. On Windows a
//! paste arrives as rapid `Event::Key` events, so [`BurstFilter`] groups
//! contiguous text-key bursts of at least [`BURST_MIN`] events separated by
//! less than [`BURST_GAP`] into a single [`ShellInput::Paste`].

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use std::time::Duration;
use tokio::sync::mpsc;

pub const BURST_GAP: Duration = Duration::from_millis(8);
pub const BURST_MIN: usize = 3;

/// Input forwarded from the blocking crossterm reader thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellInput {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize,
}

/// Windows only: turns a burst of key presses into one [`ShellInput::Paste`].
#[derive(Debug, Default)]
pub struct BurstFilter {
    held: Vec<KeyEvent>,
}

impl BurstFilter {
    /// Consume a key event.
    ///
    /// Returns `None` when the event is dropped (`Release`) or held inside a
    /// potential paste burst. Returns `Some` when held keys must be flushed
    /// before forwarding this non-text key.
    pub fn push(&mut self, key: KeyEvent) -> Option<Vec<ShellInput>> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if is_text_key(&key) {
            self.held.push(key);
            None
        } else {
            let mut out = self.flush();
            out.push(ShellInput::Key(key));
            Some(out)
        }
    }

    /// Drain held keys: fewer than [`BURST_MIN`] become individual `Key`
    /// events; [`BURST_MIN`] or more become one `Paste`.
    pub fn flush(&mut self) -> Vec<ShellInput> {
        if self.held.is_empty() {
            return Vec::new();
        }
        if self.held.len() < BURST_MIN {
            return self.held.drain(..).map(ShellInput::Key).collect();
        }
        let mut text = String::with_capacity(self.held.len());
        for key in self.held.drain(..) {
            match key.code {
                KeyCode::Char(ch) => text.push(ch),
                KeyCode::Enter => text.push('\n'),
                KeyCode::Tab => text.push('\t'),
                _ => {}
            }
        }
        vec![ShellInput::Paste(text)]
    }
}

fn is_text_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(_) => {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            // Shift is fine; Ctrl+Alt together is AltGr on Windows and is text.
            ctrl == alt
        }
        KeyCode::Enter => key.modifiers.is_empty(),
        KeyCode::Tab => true,
        _ => false,
    }
}

fn is_ignored_mouse(mouse: &MouseEvent) -> bool {
    matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::Drag(_))
}

#[cfg(windows)]
fn send_all(tx: &mpsc::UnboundedSender<ShellInput>, items: Vec<ShellInput>) -> bool {
    for item in items {
        if tx.send(item).is_err() {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn handle_windows_event(
    ev: Event,
    filter: &mut BurstFilter,
    tx: &mpsc::UnboundedSender<ShellInput>,
) -> bool {
    match ev {
        Event::Key(key) => {
            if let Some(items) = filter.push(key) {
                return send_all(tx, items);
            }
            true
        }
        Event::Mouse(mouse) => {
            if is_ignored_mouse(&mouse) {
                return true;
            }
            if !send_all(tx, filter.flush()) {
                return false;
            }
            tx.send(ShellInput::Mouse(mouse)).is_ok()
        }
        Event::Paste(text) => {
            if !send_all(tx, filter.flush()) {
                return false;
            }
            tx.send(ShellInput::Paste(text)).is_ok()
        }
        Event::Resize(_, _) => {
            if !send_all(tx, filter.flush()) {
                return false;
            }
            tx.send(ShellInput::Resize).is_ok()
        }
        _ => true,
    }
}

/// Spawn one background thread that reads terminal events and forwards them on `tx`.
///
/// Drops `MouseEventKind::Moved` and `MouseEventKind::Drag` on all platforms.
/// Exits cleanly when `tx` is closed or `event::read()` fails.
pub fn spawn_reader(tx: mpsc::UnboundedSender<ShellInput>) {
    #[cfg(not(windows))]
    std::thread::spawn(move || loop {
        match event::read() {
            Ok(Event::Key(key)) => {
                if tx.send(ShellInput::Key(key)).is_err() {
                    break;
                }
            }
            Ok(Event::Mouse(mouse)) => {
                if is_ignored_mouse(&mouse) {
                    continue;
                }
                if tx.send(ShellInput::Mouse(mouse)).is_err() {
                    break;
                }
            }
            Ok(Event::Paste(text)) => {
                if tx.send(ShellInput::Paste(text)).is_err() {
                    break;
                }
            }
            Ok(Event::Resize(_, _)) => {
                if tx.send(ShellInput::Resize).is_err() {
                    break;
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    });

    #[cfg(windows)]
    std::thread::spawn(move || {
        let mut filter = BurstFilter::default();
        loop {
            let ev = match event::read() {
                Ok(ev) => ev,
                Err(_) => break,
            };
            if !handle_windows_event(ev, &mut filter, &tx) {
                break;
            }
            loop {
                match event::poll(BURST_GAP) {
                    Ok(true) => match event::read() {
                        Ok(next_ev) => {
                            if !handle_windows_event(next_ev, &mut filter, &tx) {
                                return;
                            }
                        }
                        Err(_) => return,
                    },
                    Ok(false) => {
                        if !send_all(&tx, filter.flush()) {
                            return;
                        }
                        break;
                    }
                    Err(_) => {
                        let _ = send_all(&tx, filter.flush());
                        return;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::shell::approval_card::{ApprovalTier, BoundApprovalCard};
    use crate::tui::shell::state::{FocusPane, ShellCommand, ShellOptions, ShellState, ViewId};
    use crate::tui::shell::theme::ColorMode;
    use sovereign_types::ApprovalRequest;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn key_release(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Release)
    }

    #[test]
    fn typed_keys_stay_keys() {
        let mut filter = BurstFilter::default();
        let mut out = Vec::new();
        for ch in ['h', 'e', 'l', 'l', 'o'] {
            let k = key(KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(filter.push(k).is_none());
            out.extend(filter.flush());
        }
        assert_eq!(
            out,
            vec![
                ShellInput::Key(key(KeyCode::Char('h'), KeyModifiers::NONE)),
                ShellInput::Key(key(KeyCode::Char('e'), KeyModifiers::NONE)),
                ShellInput::Key(key(KeyCode::Char('l'), KeyModifiers::NONE)),
                ShellInput::Key(key(KeyCode::Char('l'), KeyModifiers::NONE)),
                ShellInput::Key(key(KeyCode::Char('o'), KeyModifiers::NONE)),
            ]
        );
    }

    #[test]
    fn a_burst_becomes_one_paste() {
        let mut filter = BurstFilter::default();
        for ch in "/send".chars() {
            assert!(filter
                .push(key(KeyCode::Char(ch), KeyModifiers::NONE))
                .is_none());
        }
        assert!(filter
            .push(key(KeyCode::Enter, KeyModifiers::NONE))
            .is_none());
        assert_eq!(
            filter.flush(),
            vec![ShellInput::Paste("/send\n".to_owned())]
        );
    }

    #[test]
    fn two_fast_keys_stay_keys() {
        let mut filter = BurstFilter::default();
        let a = key(KeyCode::Char('a'), KeyModifiers::NONE);
        let b = key(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(filter.push(a).is_none());
        assert!(filter.push(b).is_none());
        assert_eq!(filter.flush(), vec![ShellInput::Key(a), ShellInput::Key(b)]);
    }

    #[test]
    fn ctrl_key_flushes_first() {
        let mut filter = BurstFilter::default();
        let a = key(KeyCode::Char('a'), KeyModifiers::NONE);
        let b = key(KeyCode::Char('b'), KeyModifiers::NONE);
        let ctrl_y = key(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert!(filter.push(a).is_none());
        assert!(filter.push(b).is_none());
        assert_eq!(
            filter.push(ctrl_y),
            Some(vec![
                ShellInput::Key(a),
                ShellInput::Key(b),
                ShellInput::Key(ctrl_y),
            ])
        );
        assert!(filter.flush().is_empty());
    }

    #[test]
    fn release_events_are_dropped() {
        let mut filter = BurstFilter::default();
        assert!(filter
            .push(key(KeyCode::Char('/'), KeyModifiers::NONE))
            .is_none());
        assert!(filter
            .push(key_release(KeyCode::Char('/'), KeyModifiers::NONE))
            .is_none());
        assert!(filter
            .push(key(KeyCode::Char('s'), KeyModifiers::NONE))
            .is_none());
        assert!(filter
            .push(key_release(KeyCode::Char('s'), KeyModifiers::NONE))
            .is_none());
        assert!(filter
            .push(key(KeyCode::Char('e'), KeyModifiers::NONE))
            .is_none());
        assert!(filter
            .push(key_release(KeyCode::Char('y'), KeyModifiers::CONTROL))
            .is_none());
        assert_eq!(filter.flush(), vec![ShellInput::Paste("/se".to_owned())]);
    }

    #[test]
    fn altgr_is_text() {
        let mut filter = BurstFilter::default();
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert!(filter.push(key(KeyCode::Char('@'), altgr)).is_none());
        assert!(filter
            .push(key(KeyCode::Char('a'), KeyModifiers::NONE))
            .is_none());
        assert!(filter.push(key(KeyCode::Char('€'), altgr)).is_none());
        assert_eq!(filter.flush(), vec![ShellInput::Paste("@a€".to_owned())]);
    }

    #[test]
    fn pasted_send_is_refused_end_to_end() {
        let mut filter = BurstFilter::default();
        for ch in "/send".chars() {
            assert!(filter
                .push(key(KeyCode::Char(ch), KeyModifiers::NONE))
                .is_none());
        }
        assert!(filter
            .push(key(KeyCode::Enter, KeyModifiers::NONE))
            .is_none());
        let events = filter.flush();
        assert_eq!(events, vec![ShellInput::Paste("/send\n".to_owned())]);

        let mut state = ShellState::new(ShellOptions::default(), ColorMode::NoColor, false);
        state.active_view = ViewId::Approvals;
        state.focus = FocusPane::Composer;
        let card = BoundApprovalCard::from_request(&ApprovalRequest {
            id: "apr-mail-guard".to_owned(),
            tool: "email_send".to_owned(),
            risk: "high".to_owned(),
            args: serde_json::json!({
                "tier": "strict",
                "summary": "Send invoice email",
                "preview": {
                    "kind": "email",
                    "from": "me@example.local",
                    "to": ["ops@example.local"],
                    "subject": "Invoice ready",
                    "body_preview": "Total due."
                }
            }),
        });
        assert_eq!(card.tier, ApprovalTier::Strict);
        assert!(card.is_email_send);
        state.approvals.upsert_card(card);
        state
            .approvals
            .set_visible_flags(&["apr-mail-guard".to_owned()]);
        state.approvals.move_focus(0);

        let mut commands = Vec::new();
        for ev in events {
            match ev {
                ShellInput::Paste(text) => commands.extend(state.handle_paste(&text)),
                ShellInput::Key(k) => commands.extend(state.handle_key(k)),
                ShellInput::Mouse(_) | ShellInput::Resize => {}
            }
        }
        assert!(state.composer_pasted_send_blocked);
        assert!(state
            .banner
            .as_ref()
            .is_some_and(|(msg, is_err)| *is_err && msg.contains("pasted /send is blocked")));
        // Even a follow-up manual Enter must not submit a blocked pasted /send.
        commands.extend(state.handle_key(key(KeyCode::Enter, KeyModifiers::NONE)));

        assert!(
            !commands
                .iter()
                .any(|c| matches!(c, ShellCommand::SubmitApproval(_))),
            "pasted /send must never produce SubmitApproval: {commands:?}"
        );
    }
}
