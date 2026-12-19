//! OS-facing desktop boundary for MAOS Dive.
//!
//! This crate defines the frozen [`Desktop`] trait, shared observation/action
//! types, the [`Command`] grammar representation, and an in-memory
//! [`FakeDesktop`] for deterministic tests. Windows implementations (`win/`)
//! are added by DV-01 (eyes) and DV-02 (hands).

pub mod command;
pub mod desktop;
pub mod fake;
pub mod types;
#[cfg(windows)]
pub mod win;

pub use command::{ClickButton, Command, OpenTarget, ScrollDir, ScrollTarget, MAX_WAIT_MS};
pub use desktop::{Desktop, DiveError, DiveResult};
pub use fake::{FakeDesktop, FakeRecord};
pub use types::{AxElement, Mode, ObsId, Observation, Rect, Settle, Target, ActOutcome};
