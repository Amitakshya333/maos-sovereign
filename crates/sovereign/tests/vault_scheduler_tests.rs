//! F9: automated vault maintenance loop (drop poll + watched scan + rollup +
//! retention) with shutdown cleanup.

use sovereign::audit::AuditStore;
use sovereign::config::{VaultConfig, WatchedFolder};
use sovereign::services::{run_vault_maintenance_once, start_vault_scheduler, DaemonAuditSink};
use sovereign_kb::vault::{Caller, NewSource, VaultDb};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fresh_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sovereign_sched_{label}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_csv() -> String {
    // Fresh timestamps: the once-cycle also runs retention, so fixed old
    // dates would be correctly purged before the assertions run.
    let now = chrono::Utc::now();
    let t1 = now.format("%Y-%m-%dT%H:00:00Z");
    let t2 = (now + chrono::Duration::hours(1)).format("%Y-%m-%dT%H:00:00Z");
    format!("timestamp,entity_id,reading\n{t1},E-01,3.5\n{t2},E-01,4.5\n")
}

fn vault_config(
    root: &std::path::Path,
    drop: PathBuf,
    share: PathBuf,
    interval: u64,
) -> VaultConfig {
    VaultConfig {
        enabled: true,
        raw_db: root.join("vault/raw.sqlite"),
        notes_dir: root.join("vault/notes"),
        domain_file: root.join("vault/domain.json"),
        digest_time: "06:00".to_owned(),
        drop_folder: Some(drop),
        watched_folders: vec![WatchedFolder {
            path: share,
            scope: "ops".to_owned(),
            labels: Vec::new(),
            clearance: "internal".to_owned(),
            retention_days: None,
        }],
        poll_interval_secs: interval,
        retention_days: 90,
        label_packs: Vec::new(),
        external_export_scopes: Vec::new(),
        export_root: root.join("vault/export"),
        label_packs_dir: root.join("vault/label_packs"),
    }
}

fn register_drop_source(db: &VaultDb, drop: &std::path::Path) {
    db.insert_source(
        &Caller::workstation_admin(),
        &NewSource {
            source_id: "src_drop".to_owned(),
            kind: "drop_folder".to_owned(),
            location: drop.to_string_lossy().into_owned(),
            scope: "ops".to_owned(),
            labels: Vec::new(),
            clearance: "internal".to_owned(),
            retention_days: 90,
        },
    )
    .unwrap();
}

#[test]
fn maintenance_once_runs_poll_scan_and_rollup() {
    let root = fresh_dir("once");
    let drop = root.join("drop");
    let share = root.join("share");
    std::fs::create_dir_all(&drop).unwrap();
    std::fs::create_dir_all(&share).unwrap();
    std::fs::write(drop.join("a.csv"), test_csv()).unwrap();
    std::fs::write(share.join("b.csv"), test_csv()).unwrap();
    let cfg = vault_config(&root, drop.clone(), share.clone(), 30);
    let db = VaultDb::open(&cfg.raw_db).unwrap();
    let audit = Arc::new(AuditStore::open(&root.join("audit-data")).unwrap());
    let sink = DaemonAuditSink(Arc::clone(&audit));
    register_drop_source(&db, &drop);
    let caller = Caller::workstation_admin();

    let report = run_vault_maintenance_once(&db, &cfg, Some(&sink), true).unwrap();
    assert_eq!(report.drop_ingested, 1);
    assert_eq!(report.drop_moved, 1);
    assert_eq!(report.watched_ingested, 1);
    assert!(report.rollup_buckets >= 4);

    // Drop file moved; watched file stays; rows + buckets landed.
    assert!(drop.join("done").join("a.csv").exists());
    assert!(share.join("b.csv").exists());
    assert_eq!(db.count_series(&caller, "src_drop").unwrap(), 2);
    assert_eq!(db.count_hourly(&caller, "src_drop").unwrap(), 2);
    assert!(audit.verify().ok);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn scheduler_loop_polls_drop_automatically() {
    let root = fresh_dir("loop");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    let cfg = vault_config(&root, drop.clone(), root.join("share"), 1);
    let db = Arc::new(VaultDb::open(&cfg.raw_db).unwrap());
    let audit = Arc::new(AuditStore::open(&root.join("audit-data")).unwrap());
    register_drop_source(&db, &drop);

    let scheduler = start_vault_scheduler(Arc::clone(&db), cfg, audit).unwrap();
    // Drop the file AFTER the loop starts: pickup must be automatic.
    std::fs::write(drop.join("late.csv"), test_csv()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if drop.join("done").join("late.csv").exists() {
            break;
        }
        assert!(Instant::now() < deadline, "scheduler never polled the drop");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let caller = Caller::workstation_admin();
    assert_eq!(db.count_manifest(&caller, "src_drop", None).unwrap(), 1);
    assert_eq!(db.count_series(&caller, "src_drop").unwrap(), 2);
    scheduler.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn scheduler_shutdown_stops_polling() {
    let root = fresh_dir("shutdown");
    let drop = root.join("drop");
    std::fs::create_dir_all(&drop).unwrap();
    let cfg = vault_config(&root, drop.clone(), root.join("share"), 1);
    let db = Arc::new(VaultDb::open(&cfg.raw_db).unwrap());
    let audit = Arc::new(AuditStore::open(&root.join("audit-data")).unwrap());
    register_drop_source(&db, &drop);

    let scheduler = start_vault_scheduler(Arc::clone(&db), cfg, audit).unwrap();
    scheduler.shutdown().await;
    std::fs::write(drop.join("after.csv"), test_csv()).unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        drop.join("after.csv").exists(),
        "stopped scheduler must not move files"
    );
    assert!(!drop.join("done").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn drop_scheduler_preserves_each_sources_scope_and_clearance() {
    let root = fresh_dir("multi_drop_acl");
    let drop_a = root.join("drop_a");
    let drop_b = root.join("drop_b");
    let share = root.join("share");
    std::fs::create_dir_all(&drop_a).unwrap();
    std::fs::create_dir_all(&drop_b).unwrap();
    std::fs::create_dir_all(&share).unwrap();
    std::fs::write(drop_a.join("a.csv"), test_csv()).unwrap();
    std::fs::write(drop_b.join("b.csv"), test_csv()).unwrap();

    let cfg = vault_config(&root, drop_a.clone(), share, 30);
    let db = VaultDb::open(&cfg.raw_db).unwrap();
    let audit = Arc::new(AuditStore::open(&root.join("audit-data")).unwrap());
    let sink = DaemonAuditSink(Arc::clone(&audit));
    let admin = Caller::workstation_admin();

    db.insert_source(
        &admin,
        &NewSource {
            source_id: "src_drop_a".to_owned(),
            kind: "drop_folder".to_owned(),
            location: drop_a.to_string_lossy().into_owned(),
            scope: "plant_a".to_owned(),
            labels: Vec::new(),
            clearance: "internal".to_owned(),
            retention_days: 90,
        },
    )
    .unwrap();
    db.insert_source(
        &admin,
        &NewSource {
            source_id: "src_drop_b".to_owned(),
            kind: "drop_folder".to_owned(),
            location: drop_b.to_string_lossy().into_owned(),
            scope: "plant_b".to_owned(),
            labels: Vec::new(),
            clearance: "restricted".to_owned(),
            retention_days: 90,
        },
    )
    .unwrap();

    let report = run_vault_maintenance_once(&db, &cfg, Some(&sink), false).unwrap();
    assert_eq!(report.drop_dirs_polled, 2);
    assert_eq!(report.drop_ingested, 2);

    let plant_a_caller = Caller::new("usr_a", vec!["plant_a".to_owned()], vec!["internal".to_owned()]);
    let plant_b_restricted = Caller::new("usr_b", vec!["plant_b".to_owned()], vec!["restricted".to_owned()]);
    assert_eq!(db.count_series(&plant_a_caller, "src_drop_a").unwrap(), 2);
    assert_eq!(db.count_series(&plant_a_caller, "src_drop_b").unwrap(), 0);
    assert_eq!(db.count_series(&plant_b_restricted, "src_drop_b").unwrap(), 2);

    let _ = std::fs::remove_dir_all(&root);
}
