//! Interactive Terminal User Interface (`sovereign tui`) connected to the local daemon HTTP/SSE API.

pub mod app;
pub mod client;
pub mod desk;
pub mod input_reader;
pub mod render;
pub mod shell;
pub mod state;

pub use app::{run_tui, TuiOptions};
