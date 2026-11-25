use serde::{Deserialize, Serialize};
use std::future::Future;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VramSnapshot {
    pub used_mb: u64,
    pub total_mb: u64,
}

/// TTL cache around `nvidia-smi` VRAM polling so frequent `/api/status` calls do not spawn a
/// subprocess on every poll.
pub struct VramCache {
    ttl: Duration,
    state: Mutex<Option<(Instant, Option<VramSnapshot>)>>,
}

impl Default for VramCache {
    fn default() -> Self {
        Self::new(Duration::from_secs(2))
    }
}

impl VramCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            state: Mutex::new(None),
        }
    }

    pub async fn get(&self) -> Option<VramSnapshot> {
        self.get_with(query_vram_nvidia_smi).await
    }

    pub async fn get_with<F, Fut>(&self, fetcher: F) -> Option<VramSnapshot>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Option<VramSnapshot>>,
    {
        let mut guard = self.state.lock().await;
        if let Some((fetched_at, cached)) = *guard {
            if fetched_at.elapsed() < self.ttl {
                return cached;
            }
        }
        let fresh = fetcher().await;
        *guard = Some((Instant::now(), fresh));
        fresh
    }
}

/// Query real GPU VRAM usage via `nvidia-smi` with a 2-second timeout.
///
/// Returns `None` if `nvidia-smi` is absent, times out, or produces unparseable output
/// (never fabricates placeholder numbers).
pub async fn query_vram_nvidia_smi() -> Option<VramSnapshot> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);

    let fut = cmd.output();
    let output = tokio::time::timeout(Duration::from_secs(2), fut)
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    parse_nvidia_smi_csv(text)
}

/// Parse `memory.used, memory.total` CSV output from `nvidia-smi`.
pub fn parse_nvidia_smi_csv(stdout: &str) -> Option<VramSnapshot> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split(',');
        let used = parts.next()?.trim().parse::<u64>().ok()?;
        let total = parts.next()?.trim().parse::<u64>().ok()?;
        if total == 0 {
            return None;
        }
        return Some(VramSnapshot {
            used_mb: used,
            total_mb: total,
        });
    }
    None
}
