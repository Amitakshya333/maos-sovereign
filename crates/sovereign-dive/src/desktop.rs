use crate::command::Command;
use crate::types::{ActOutcome, Mode, ObsId, Observation, Settle, Target};
use std::time::Duration;
use thiserror::Error;

/// Errors returned by [`Desktop`] implementations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DiveError {
    #[error("target window not found: {0}")]
    TargetNotFound(String),
    #[error("target belongs to a protected application: {0}")]
    ProtectedApp(String),
    #[error("target window is owned by MAOS and cannot be acted on")]
    MaosWindowExcluded,
    #[error("accessibility tree unavailable: {0}")]
    UiaUnavailable(String),
    #[error("observation is stale or already consumed: {0}")]
    StaleObservation(String),
    #[error("invalid command: {0}")]
    InvalidCommand(String),
    #[error("operation unsupported on this platform: {0}")]
    PlatformUnsupported(String),
    #[error("cancelled: {0}")]
    Cancelled(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("internal error: {0}")]
    Internal(String),
}

pub type DiveResult<T> = std::result::Result<T, DiveError>;

/// Frozen OS boundary for MAOS Dive (PLAN §3.1, `docs/dive/CONTRACTS.md`).
///
/// Implementations:
/// - `WinDesktop` (`#[cfg(windows)]`, assembled from DV-01 eyes + DV-02 hands):
///   owns all UIA COM objects on one dedicated thread (COM initialized there)
///   and is driven over channels so `WinDesktop` stays `Send + Sync`. Never
///   share COM interface pointers across threads. The daemon invokes `Desktop`
///   methods via `tokio::task::spawn_blocking`.
/// - [`crate::FakeDesktop`] (deterministic in-memory test double)
pub trait Desktop: Send + Sync {
    /// Capture a frame (password rects blacked out, ≤ 1280 px, multiples of 28)
    /// and a cached `#N` accessibility table for `target`, minting a single-use
    /// [`ObsId`]. Fails closed if UIA cannot be read safely.
    fn observe(&self, target: Target) -> DiveResult<Observation>;

    /// Execute an OS verb (`press`, `type_el`, `focus`, `click`, `type`, `key`,
    /// `scroll`, `open`) against the observation identified by `obs_id`.
    /// Loop-control verbs (`wait`, `inspect`, `ask`, `say`, `done`, `fail`)
    /// must return [`DiveError::InvalidCommand`].
    /// Implementations must validate target/foreground/age and **consume
    /// `obs_id` before injecting any OS input**. `Mode::DryRun` still consumes
    /// `obs_id`.
    fn act(&self, obs_id: &ObsId, cmd: &Command, mode: Mode) -> DiveResult<ActOutcome>;

    /// Wait up to `timeout` for visible change relative to `before`.
    fn settle(&self, before: &Observation, timeout: Duration) -> Settle;
}
