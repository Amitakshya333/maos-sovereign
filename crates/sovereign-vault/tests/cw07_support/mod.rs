//! Shared CW-07 test helpers (tests-only; industry nouns are allowed here).

use sovereign_safety::audit::AuditLog;
use sovereign_vault::{Caller, NewSource, VaultDb};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// `eval/coworker/fixtures` workspace directory (never mutated; tests copy from it).
pub fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/coworker/fixtures")
}

/// Fresh empty temp dir, unique per call.
pub fn fresh_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sovereign_cw07_{label}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Copy a whole fixture set (`manufacturing`, `cold_chain`, `retail`) into `dst`.
pub fn copy_fixture_set(set: &str, dst: &Path) {
    copy_dir_recursive(&fixtures_root().join(set), dst);
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(src)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Vault DB + isolated HMAC audit ledger under `root`.
pub fn open_db_audit(root: &Path) -> (VaultDb, AuditLog) {
    let db = VaultDb::open(root.join("vault/raw.sqlite")).unwrap();
    let audit = AuditLog::open(root.join("audit")).unwrap();
    (db, audit)
}

pub fn admin() -> Caller {
    Caller::workstation_admin()
}

pub fn drop_source(id: &str, dir: &Path, scope: &str) -> NewSource {
    NewSource {
        source_id: id.to_owned(),
        kind: "drop_folder".to_owned(),
        location: dir.to_string_lossy().into_owned(),
        scope: scope.to_owned(),
        labels: Vec::new(),
        clearance: "internal".to_owned(),
        retention_days: 90,
    }
}

pub fn watched_source(id: &str, dir: &Path, scope: &str) -> NewSource {
    NewSource {
        source_id: id.to_owned(),
        kind: "watched_folder".to_owned(),
        location: dir.to_string_lossy().into_owned(),
        scope: scope.to_owned(),
        labels: Vec::new(),
        clearance: "internal".to_owned(),
        retention_days: 90,
    }
}

/// `kind` of every audit event in order.
pub fn audit_kinds(audit: &AuditLog) -> Vec<String> {
    audit
        .events_since(0)
        .unwrap()
        .iter()
        .map(|e| {
            e.event
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned()
        })
        .collect()
}
