//! MAOS Sovereign TUI desk (built beside `tui/shell/` until order 08).

pub mod app;
pub mod canvas;
pub mod chrome;
pub mod dive;
pub mod face;
pub mod input;
pub mod kit;
pub mod msg;
pub mod net;
pub mod overlays;
pub mod rooms;
pub mod rows;
#[cfg(debug_assertions)]
pub mod shot;
pub mod state;
pub mod text;
pub mod tone;

pub use app::run_desk;
