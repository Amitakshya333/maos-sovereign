use sovereign_types::{Result, SovereignError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lightweight RAII temporary directory inside `std::env::temp_dir()`.
pub(crate) struct TempWorkDir {
    path: PathBuf,
}

impl TempWorkDir {
    pub(crate) fn new(prefix: &str) -> Result<Self> {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("{prefix}_{pid}_{seq}"));
        std::fs::create_dir_all(&dir).map_err(|e| {
            SovereignError::Io(format!(
                "failed to create temporary directory {}: {e}",
                dir.display()
            ))
        })?;
        Ok(Self { path: dir })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
