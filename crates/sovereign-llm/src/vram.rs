use crate::config::ModelEntry;
use serde::{Deserialize, Serialize};
use sovereign_types::ModelRole;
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

impl VramSnapshot {
    pub fn free_mb(self) -> u64 {
        self.total_mb.saturating_sub(self.used_mb)
    }
}

#[async_trait::async_trait]
pub trait VramProbe: Send + Sync {
    async fn snapshot(&self) -> Option<VramSnapshot>;
}

#[derive(Default)]
pub struct SystemVramProbe {
    cache: VramCache,
}

#[async_trait::async_trait]
impl VramProbe for SystemVramProbe {
    async fn snapshot(&self) -> Option<VramSnapshot> {
        self.cache.get().await
    }
}

pub const DEFAULT_MODEL_WEIGHT_MB: u64 = 4_600;
pub const DEFAULT_KV_OVERHEAD_MB: u64 = 1_024;
pub const CODE_LARGE_KV_OVERHEAD_MB: u64 = 1_536;

/// Estimate total GPU VRAM needed (weights + projector + KV cache headroom) for one model.
pub fn estimate_model_vram_mb(entry: &ModelEntry, code_context_window: u32) -> u64 {
    let weights_bytes = entry
        .size_bytes
        .or_else(|| std::fs::metadata(&entry.model_path).ok().map(|m| m.len()));
    let mmproj_bytes = entry.mmproj_size_bytes.or_else(|| {
        entry
            .mmproj_path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()))
    });
    let weights_mb = weights_bytes
        .map(|b| b.div_ceil(1024 * 1024))
        .unwrap_or(DEFAULT_MODEL_WEIGHT_MB)
        + mmproj_bytes
            .map(|b| b.div_ceil(1024 * 1024))
            .unwrap_or(0);
    let kv_mb = if entry.role == ModelRole::Code && code_context_window > 8192 {
        CODE_LARGE_KV_OVERHEAD_MB
    } else {
        DEFAULT_KV_OVERHEAD_MB
    };
    weights_mb + kv_mb
}

/// Return true only when real VRAM telemetry proves `first` and `second` fit together.
pub fn can_hold_dual_models(
    snap: Option<VramSnapshot>,
    first: &ModelEntry,
    second: &ModelEntry,
    code_context_window: u32,
    first_already_resident: bool,
) -> bool {
    if first.id == second.id {
        return true;
    }
    let Some(s) = snap else {
        return false;
    };
    let first_mb = estimate_model_vram_mb(first, code_context_window);
    let second_mb = estimate_model_vram_mb(second, code_context_window);
    let total_needed = first_mb + second_mb;
    if total_needed > s.total_mb {
        return false;
    }
    if first_already_resident {
        s.free_mb() >= second_mb
    } else {
        s.free_mb() >= total_needed
    }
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
