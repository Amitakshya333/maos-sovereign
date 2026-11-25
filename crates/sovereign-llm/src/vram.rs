use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VramSnapshot {
    pub used_mb: u64,
    pub total_mb: u64,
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
