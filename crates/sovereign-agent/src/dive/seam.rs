//! Frozen policy seam separating the Dive loop (DV-03) from the Dive gate &
//! governance implementation (DV-04). Do not edit after DV-00b merges.

use async_trait::async_trait;
use sovereign_dive::{AxElement, Command, Mode, Observation, Target};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    Confirm { reason: String },
    Deny { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub run_id: String,
    pub task: String,
    pub mode: Mode,
    pub target: Target,
    pub target_app: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub lease_id: String,
    pub run_id: String,
    pub target: Target,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeReason {
    RunEnd,
    Stop,
    KillSwitch,
    Timeout,
    AppExit,
    ProtectedApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    Denied,
    TimedOut,
    ProtectedApp(String),
    MaosWindow,
    Unauthorized,
}

#[async_trait]
pub trait DivePolicy: Send + Sync {
    /// Obtain run approval via `ApprovalHub` and mint a memory-only [`Lease`].
    async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError>;

    /// Checked before every `observe` and `act`.
    fn lease_alive(&self, lease: &Lease) -> bool;

    /// Pure, no-I/O gate evaluation for a single command.
    fn assess(&self, cmd: &Command, target: Option<&AxElement>, obs: &Observation) -> GateVerdict;

    /// Request per-action confirmation; returns `false` on deny or expiry.
    async fn confirm_action(&self, lease: &Lease, cmd: &Command, reason: &str) -> bool;

    /// Revoke the lease and record `dive_lease_revoked` with the matching reason.
    fn revoke(&self, lease: &Lease, reason: RevokeReason);
}
