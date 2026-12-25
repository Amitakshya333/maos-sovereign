use sovereign_types::{ApprovalRequest, Result, SovereignError};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// Default operator approval timeout (5 minutes per `A10`).
pub const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Allowed,
    Denied,
    TimedOut,
    Cancelled,
}

/// Lightweight cancellation signal backed by `tokio::sync::watch`.
#[derive(Clone)]
pub struct CancelSignal {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl Default for CancelSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelSignal {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub async fn wait_cancelled(&self) {
        let mut rx = self.rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

struct PendingApproval {
    tx: oneshot::Sender<bool>,
    request: Option<ApprovalRequest>,
    owner_user_id: Option<String>,
}

/// Tracks pending tool approvals across active chat runs and enforces timeouts.
#[derive(Default)]
pub struct ApprovalHub {
    pending: Mutex<HashMap<String, PendingApproval>>,
}

impl ApprovalHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, approval_id: &str) -> Result<oneshot::Receiver<bool>> {
        let (tx, rx) = oneshot::channel();
        let mut guard = self
            .pending
            .lock()
            .map_err(|_| SovereignError::Internal("approval hub mutex poisoned".into()))?;
        guard.insert(
            approval_id.to_owned(),
            PendingApproval {
                tx,
                request: None,
                owner_user_id: None,
            },
        );
        Ok(rx)
    }

    pub fn register_request(&self, request: ApprovalRequest) -> Result<oneshot::Receiver<bool>> {
        self.register_request_for_user(request, None)
    }

    pub fn register_request_for_user(
        &self,
        request: ApprovalRequest,
        owner_user_id: Option<String>,
    ) -> Result<oneshot::Receiver<bool>> {
        let (tx, rx) = oneshot::channel();
        let mut guard = self
            .pending
            .lock()
            .map_err(|_| SovereignError::Internal("approval hub mutex poisoned".into()))?;
        guard.insert(
            request.id.clone(),
            PendingApproval {
                tx,
                request: Some(request),
                owner_user_id,
            },
        );
        Ok(rx)
    }

    pub fn list_pending(&self) -> Vec<ApprovalRequest> {
        let Ok(guard) = self.pending.lock() else {
            return Vec::new();
        };
        let mut items: Vec<ApprovalRequest> =
            guard.values().filter_map(|p| p.request.clone()).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    pub fn list_pending_for_user(&self, user_id: &str) -> Vec<ApprovalRequest> {
        let Ok(guard) = self.pending.lock() else {
            return Vec::new();
        };
        let mut items: Vec<ApprovalRequest> = guard
            .values()
            .filter(|p| p.owner_user_id.as_deref() == Some(user_id))
            .filter_map(|p| p.request.clone())
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    /// Returns `None` if no such pending approval exists, `Some(owner_opt)` if it exists.
    pub fn owner_of(&self, approval_id: &str) -> Option<Option<String>> {
        let guard = self.pending.lock().ok()?;
        guard.get(approval_id).map(|p| p.owner_user_id.clone())
    }

    /// Atomically snapshot `(owner_user_id, request)` for a pending approval under one lock.
    pub fn pending_snapshot(
        &self,
        approval_id: &str,
    ) -> Option<(Option<String>, Option<ApprovalRequest>)> {
        let guard = self.pending.lock().ok()?;
        guard
            .get(approval_id)
            .map(|p| (p.owner_user_id.clone(), p.request.clone()))
    }

    pub async fn wait_for_decision(
        &self,
        approval_id: &str,
        rx: oneshot::Receiver<bool>,
        timeout: Duration,
        cancel: &CancelSignal,
    ) -> ApprovalOutcome {
        let outcome = tokio::select! {
            biased;
            _ = cancel.wait_cancelled() => ApprovalOutcome::Cancelled,
            res = rx => match res {
                Ok(true) => ApprovalOutcome::Allowed,
                Ok(false) | Err(_) => ApprovalOutcome::Denied,
            },
            _ = tokio::time::sleep(timeout) => ApprovalOutcome::TimedOut,
        };
        self.remove(approval_id);
        outcome
    }

    pub fn resolve(&self, approval_id: &str, allow: bool) -> Result<bool> {
        let entry = {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| SovereignError::Internal("approval hub mutex poisoned".into()))?;
            guard.remove(approval_id)
        };
        let Some(pending) = entry else {
            return Ok(false);
        };
        let _ = pending.tx.send(allow);
        Ok(true)
    }

    pub fn remove(&self, approval_id: &str) {
        if let Ok(mut guard) = self.pending.lock() {
            guard.remove(approval_id);
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.lock().map(|g| g.len()).unwrap_or(0)
    }
}
