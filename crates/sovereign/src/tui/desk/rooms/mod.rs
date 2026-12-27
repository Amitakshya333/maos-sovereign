//! Room modules and shared message-start helper.

pub mod code;
pub mod home;
pub mod inbox;
pub mod library;
mod pane;
pub mod routines;
pub mod system;
pub mod team;

use super::msg::{Fx, Room};
use super::state::DeskState;

/// Switch to Team with `who` and hand `text` directly to `team::submit`.
pub fn start_message(s: &mut DeskState, who: &str, text: String) -> Vec<Fx> {
    let mut fx = s.go(Room::Team, None, Some(who));
    fx.extend(team::submit(s, text));
    fx
}
