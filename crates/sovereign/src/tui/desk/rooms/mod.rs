//! Room modules and shared empty-room drawing helper.

pub mod code;
pub mod home;
pub mod inbox;
pub mod library;
pub mod routines;
pub mod system;
pub mod team;

use super::canvas::{Canvas, Ink};
use super::kit;
use super::msg::{self, Fx, Room};
use super::state::DeskState;
use super::text;

/// Shared helper for skeleton rooms: draw room tabs (if any) and one centred `Loading…` line.
pub(crate) fn draw_stub(c: &mut Canvas<msg::Act>, s: &DeskState, room: Room) {
    let tab_names = room.tabs();
    if !tab_names.is_empty() {
        let items: Vec<(&str, msg::Act)> = tab_names
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, msg::Act::Tab(room, i)))
            .collect();
        let active = s.tab[room.idx()].min(tab_names.len().saturating_sub(1));
        kit::tabs(c, 3, 2, &items, active, c.tones.accent);
    }
    let label = "Loading…";
    let x = ((c.w - text::len(label) as i32) / 2).max(0);
    let y = (c.h / 2).max(2);
    c.put(x, y, label, c.tones.muted, Ink::default());
}

/// Switch to Team with `who` and hand `text` directly to `team::submit`.
pub fn start_message(s: &mut DeskState, who: &str, text: String) -> Vec<Fx> {
    let mut fx = s.go(Room::Team, None, Some(who));
    fx.extend(team::submit(s, text));
    fx
}
