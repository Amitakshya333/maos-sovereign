use serde_json::json;
use sha2::{Digest, Sha256};
use sovereign_agent::ring::{
    apply, apply_batch, check_pins, find_tool, plan_batch, preview, purge_expired,
    reconcile_after_crash, sha256_file, tier_for, undo_journal, BatchApplyMeta, BatchOpKind,
    BatchRequest, ConflictPolicy, Effect, FileHost, FileTypeFilter, JournalKind, JournalOpRow,
    JournalRow, JournalStatus, LocalFileHost, OpKind, OpStatus, PlanPins, PreviewOutcome,
    RingRoots, RingStore, SchemaCtx, SearchQuery, SearchSort, Taint, TaintLevel, TaintSource, Tier,
    ToolRunCtx, VPath,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

struct TempEnv {
    root: PathBuf,
    desktop: PathBuf,
    downloads: PathBuf,
    documents: PathBuf,
    workspace: PathBuf,
    data_dir: PathBuf,
    quarantine: PathBuf,
}

impl TempEnv {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("maos_ring_test_{}", Uuid::new_v4().simple()));
        let desktop = root.join("desktop");
        let downloads = root.join("downloads");
        let documents = root.join("documents");
        let workspace = root.join("workspace");
        let data_dir = root.join("data");
        let quarantine = data_dir.join("ring").join("quarantine");
        for d in [&desktop, &downloads, &documents, &workspace, &quarantine] {
            fs::create_dir_all(d).unwrap();
        }
        Self {
            root,
            desktop,
            downloads,
            documents,
            workspace,
            data_dir,
            quarantine,
        }
    }

    fn roots(&self) -> RingRoots {
        let mut map = BTreeMap::new();
        map.insert(
            "desktop".into(),
            self.desktop.to_string_lossy().into_owned(),
        );
        map.insert(
            "downloads".into(),
            self.downloads.to_string_lossy().into_owned(),
        );
        map.insert(
            "documents".into(),
            self.documents.to_string_lossy().into_owned(),
        );
        RingRoots::from_config(&map, &self.workspace, std::slice::from_ref(&self.data_dir)).unwrap()
    }

    fn host(&self) -> LocalFileHost {
        LocalFileHost::new(self.roots(), self.quarantine.clone())
    }

    fn store(&self) -> RingStore {
        RingStore::open(self.data_dir.join("ring").join("ring.sqlite")).unwrap()
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Deterministic SHA-256 hash of a directory tree (relative paths + directory markers + file bytes).
fn tree_hash(root: &Path) -> String {
    fn collect(base: &Path, cur: &Path, items: &mut Vec<(String, Option<String>)>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                items.push((format!("D:{rel}"), None));
                collect(base, &p, items);
            } else {
                items.push((format!("F:{rel}"), Some(sha256_file(&p).unwrap())));
            }
        }
    }

    let mut items = Vec::new();
    collect(root, root, &mut items);
    let mut hasher = Sha256::new();
    for (k, h) in items {
        hasher.update(k.as_bytes());
        hasher.update(b"|");
        if let Some(h) = h {
            hasher.update(h.as_bytes());
        }
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

#[test]
fn vpath_rejects_dotdot_absolute_backslash_and_unknown_root() {
    let env = TempEnv::new();
    let roots = env.roots();

    assert_eq!(
        roots.parse("downloads:/../x").unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        roots.parse("downloads:/C:/x").unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        roots.parse("downloads:\\x").unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        roots.parse("downloads://x").unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(
        roots.parse("C:\\temp\\x").unwrap_err().code,
        "invalid_input"
    );
    assert_eq!(roots.parse("nope:/x").unwrap_err().code, "root_unavailable");

    let valid = roots.parse("downloads:/sub/a.pdf").unwrap();
    assert_eq!(valid.root(), "downloads");
    assert_eq!(valid.rel(), "sub/a.pdf");
}

#[test]
fn roots_drop_missing_folder_and_refuse_overlap_with_deny_root() {
    let env = TempEnv::new();
    let missing_dir = env.root.join("does_not_exist");
    let mut map = BTreeMap::new();
    map.insert("desktop".into(), env.desktop.to_string_lossy().into_owned());
    map.insert(
        "downloads".into(),
        missing_dir.to_string_lossy().into_owned(),
    );

    let roots =
        RingRoots::from_config(&map, &env.workspace, std::slice::from_ref(&env.data_dir)).unwrap();
    assert_eq!(roots.missing(), &["downloads".to_owned()]);
    assert_eq!(
        roots.parse("downloads:/a.txt").unwrap_err().code,
        "root_unavailable"
    );

    let mut bad_map = BTreeMap::new();
    bad_map.insert(
        "desktop".into(),
        env.data_dir.to_string_lossy().into_owned(),
    );
    let err = RingRoots::from_config(
        &bad_map,
        &env.workspace,
        std::slice::from_ref(&env.data_dir),
    )
    .unwrap_err();
    assert!(
        err.message.contains("overlaps a protected directory"),
        "unexpected error: {err}"
    );
}

#[test]
fn store_migration_creates_all_tables_and_is_idempotent() {
    let env = TempEnv::new();
    let db_path = env.data_dir.join("ring").join("ring.sqlite");

    {
        let store1 = RingStore::open(&db_path).unwrap();
        assert_eq!(store1.user_version().unwrap(), 2);
        let tables = store1.table_names().unwrap();
        for required in [
            "ring_contacts",
            "ring_drafts",
            "ring_events",
            "ring_journal",
            "ring_journal_ops",
            "ring_memory",
            "ring_profile",
            "ring_runs",
            "ring_telemetry",
            "ring_telemetry_fts",
            "ring_thread_docs",
            "ring_threads",
        ] {
            assert!(
                tables.iter().any(|t| t == required),
                "missing expected table '{required}' in {tables:?}"
            );
        }
    }

    let store2 = RingStore::open(&db_path).unwrap();
    assert_eq!(store2.user_version().unwrap(), 2);
    assert!(store2.table_names().unwrap().len() >= 11);
}

#[tokio::test]
async fn search_files_filters_and_sorts() {
    let env = TempEnv::new();
    let host = env.host();

    let old_pdf = env.downloads.join("report_old.pdf");
    let new_pdf = env.downloads.join("report_new.pdf");
    let txt_file = env.downloads.join("notes.txt");
    fs::write(&old_pdf, b"old").unwrap();
    fs::write(&new_pdf, b"new-longer-content").unwrap();
    fs::write(&txt_file, b"report text").unwrap();

    // Set distinct mtime on old_pdf vs new_pdf.
    let old_time = SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 5);
    let f_old = fs::File::options().write(true).open(&old_pdf).unwrap();
    f_old.set_modified(old_time).unwrap();

    let res = host
        .search(&SearchQuery {
            root: VPath::parse_syntax("downloads:/").unwrap(),
            name_glob: None,
            name_contains: Some("report".into()),
            content_query: None,
            types: vec![FileTypeFilter::Pdf],
            modified_after: Some("-10d".into()),
            modified_before: None,
            min_size_kb: None,
            max_size_kb: None,
            recursive: true,
            sort: SearchSort::ModifiedDesc,
            limit: 1,
        })
        .await
        .unwrap();

    assert!(res.truncated);
    assert_eq!(res.files.len(), 1);
    assert_eq!(res.files[0].name, "report_new.pdf");

    // Without limit=1, both PDFs appear newest first.
    let res_all = host
        .search(&SearchQuery {
            root: VPath::parse_syntax("downloads:/").unwrap(),
            name_glob: Some("report_*.pdf".into()),
            name_contains: None,
            content_query: None,
            types: vec![FileTypeFilter::Pdf],
            modified_after: None,
            modified_before: None,
            min_size_kb: None,
            max_size_kb: None,
            recursive: true,
            sort: SearchSort::ModifiedDesc,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(!res_all.truncated);
    assert_eq!(res_all.files.len(), 2);
    assert_eq!(res_all.files[0].name, "report_new.pdf");
    assert_eq!(res_all.files[1].name, "report_old.pdf");
}

#[tokio::test]
async fn list_and_search_skip_symlinks_and_office_lock_files() {
    let env = TempEnv::new();
    let host = env.host();

    fs::write(env.downloads.join("real.docx"), b"doc").unwrap();
    fs::write(env.downloads.join("~$x.docx"), b"lock").unwrap();
    fs::write(env.downloads.join("desktop.ini"), b"sys").unwrap();
    fs::write(env.downloads.join("Thumbs.db"), b"sys").unwrap();
    fs::write(env.downloads.join(".hidden"), b"dot").unwrap();

    let outside = env.root.join("outside_secret.txt");
    fs::write(&outside, b"secret").unwrap();
    let link_path = env.downloads.join("link.txt");
    #[cfg(windows)]
    let _symlink_created = std::os::windows::fs::symlink_file(&outside, &link_path).is_ok();
    #[cfg(unix)]
    let _symlink_created = std::os::unix::fs::symlink(&outside, &link_path).is_ok();

    let listed = host
        .list(&VPath::parse_syntax("downloads:/").unwrap(), 1, 50)
        .await
        .unwrap();
    let listed_names: Vec<_> = listed.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(listed_names, vec!["real.docx"]);

    let searched = host
        .search(&SearchQuery {
            root: VPath::parse_syntax("downloads:/").unwrap(),
            name_glob: None,
            name_contains: None,
            content_query: None,
            types: vec![],
            modified_after: None,
            modified_before: None,
            min_size_kb: None,
            max_size_kb: None,
            recursive: true,
            sort: SearchSort::Name,
            limit: 50,
        })
        .await
        .unwrap();
    let search_names: Vec<_> = searched.files.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(search_names, vec!["real.docx"]);
}

#[tokio::test]
async fn plan_batch_writes_nothing() {
    let env = TempEnv::new();
    let host = env.host();

    fs::write(env.downloads.join("a.pdf"), b"pdf-a").unwrap();
    let before_dl = tree_hash(&env.downloads);
    let before_dt = tree_hash(&env.desktop);

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
            dest_dir: VPath::parse_syntax("desktop:/Projects/Alpha").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    assert_eq!(batch.preview.counts.mkdir, 2);
    assert_eq!(batch.preview.counts.r#move, 1);
    assert_eq!(tree_hash(&env.downloads), before_dl);
    assert_eq!(tree_hash(&env.desktop), before_dt);
}

#[tokio::test]
async fn move_batch_apply_then_undo_restores_tree_hash() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    fs::write(env.downloads.join("a.pdf"), b"alpha-bytes").unwrap();
    fs::write(env.downloads.join("b.xlsx"), b"beta-bytes").unwrap();
    let orig_dl = tree_hash(&env.downloads);
    let orig_dt = tree_hash(&env.desktop);

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/Projects/Alpha").unwrap(),
            },
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/b.xlsx").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/Projects/Beta").unwrap(),
            },
        ],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let applied = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000001",
            step_id: "a.move",
            user_id: "local:test",
            label: "Move 2 files",
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.status, JournalStatus::Applied);
    assert_eq!(applied.applied, 2);
    assert!(env.desktop.join("Projects/Alpha/a.pdf").exists());
    assert!(env.desktop.join("Projects/Beta/b.xlsx").exists());
    assert!(!env.downloads.join("a.pdf").exists());

    let undone = undo_journal(&host, &store, &applied.journal_id, "local:test")
        .await
        .unwrap();
    assert_eq!(undone.status, JournalStatus::Undone);
    assert_eq!(tree_hash(&env.downloads), orig_dl);
    assert_eq!(tree_hash(&env.desktop), orig_dt);
}

#[tokio::test]
async fn move_conflict_renames_and_never_overwrites() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    fs::write(env.downloads.join("a.pdf"), b"incoming").unwrap();
    fs::write(env.desktop.join("a.pdf"), b"existing-keep").unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
            dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000002",
            step_id: "a.move",
            user_id: "local:test",
            label: "Move conflict",
        },
    )
    .await
    .unwrap();
    assert_eq!(res.applied, 1);
    assert_eq!(
        fs::read(env.desktop.join("a.pdf")).unwrap(),
        b"existing-keep"
    );
    assert_eq!(
        fs::read(env.desktop.join("a (2).pdf")).unwrap(),
        b"incoming"
    );
}

#[tokio::test]
async fn trash_moves_to_quarantine_and_undo_restores_bytes() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    let orig_bytes = b"important-invoice-data";
    let src_path = env.downloads.join("inv.pdf");
    fs::write(&src_path, orig_bytes).unwrap();
    let expected_hash = sha256_file(&src_path).unwrap();

    // Also verify directories are rejected by trash.
    fs::create_dir_all(env.downloads.join("folder")).unwrap();
    let dir_err = plan_batch(
        &host,
        BatchOpKind::Trash,
        vec![BatchRequest::Trash {
            from: VPath::parse_syntax("downloads:/folder").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap_err();
    assert_eq!(dir_err.code, "invalid_input");

    let batch = plan_batch(
        &host,
        BatchOpKind::Trash,
        vec![BatchRequest::Trash {
            from: VPath::parse_syntax("downloads:/inv.pdf").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000003",
            step_id: "a.trash",
            user_id: "local:test",
            label: "Trash inv",
        },
    )
    .await
    .unwrap();
    assert_eq!(res.applied, 1);
    assert!(!src_path.exists());

    let q_file = env.quarantine.join(&res.journal_id).join("0__inv.pdf");
    assert!(q_file.exists());
    assert_eq!(sha256_file(&q_file).unwrap(), expected_hash);

    let undone = undo_journal(&host, &store, &res.journal_id, "local:test")
        .await
        .unwrap();
    assert_eq!(undone.status, JournalStatus::Undone);
    assert_eq!(fs::read(&src_path).unwrap(), orig_bytes);
}

#[tokio::test]
async fn apply_marks_conflict_changed_when_source_modified_after_preview() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    let f1 = env.downloads.join("first.txt");
    let f2 = env.downloads.join("second.txt");
    fs::write(&f1, b"one").unwrap();
    fs::write(&f2, b"two").unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/first.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/second.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
        ],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    // Mutate first.txt between preview and apply.
    fs::write(&f1, b"modified-after-preview").unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000004",
            step_id: "a.move",
            user_id: "local:test",
            label: "Move 2",
        },
    )
    .await
    .unwrap();
    assert_eq!(res.status, JournalStatus::Partial);
    assert_eq!(res.applied, 1);
    assert_eq!(res.failed.len(), 1);
    assert_eq!(res.failed[0].idx, 0);
    assert_eq!(res.failed[0].reason, "conflict_changed");
    assert!(env.desktop.join("second.txt").exists());
    assert!(f1.exists());
}

#[tokio::test]
async fn undo_reports_undo_conflict_when_destination_modified() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    fs::write(env.downloads.join("a.txt"), b"original-a").unwrap();
    fs::write(env.downloads.join("b.txt"), b"original-b").unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/a.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/b.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
        ],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000005",
            step_id: "a.move",
            user_id: "local:test",
            label: "Move 2",
        },
    )
    .await
    .unwrap();

    // User edits desktop:/a.txt after the move.
    fs::write(env.desktop.join("a.txt"), b"user-edited-a").unwrap();

    let undone = undo_journal(&host, &store, &res.journal_id, "local:test")
        .await
        .unwrap();
    assert_eq!(undone.status, JournalStatus::UndoPartial);
    assert_eq!(undone.undone, 1);
    assert_eq!(undone.failed.len(), 1);
    assert_eq!(undone.failed[0].idx, 0);
    assert_eq!(
        fs::read(env.desktop.join("a.txt")).unwrap(),
        b"user-edited-a"
    );
    assert!(!env.downloads.join("a.txt").exists());
    assert!(env.downloads.join("b.txt").exists());
}

#[tokio::test]
async fn cross_device_fallback_copies_verifies_then_removes_source() {
    let env = TempEnv::new();
    let host = env.host().with_force_cross_device(true);
    let store = env.store();

    let src = env.downloads.join("cross.bin");
    fs::write(&src, b"cross-device-payload-123456").unwrap();
    let src_hash = sha256_file(&src).unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/cross.bin").unwrap(),
            dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[],
        BatchApplyMeta {
            run_id: "rr_test00000006",
            step_id: "a.move",
            user_id: "local:test",
            label: "Cross device",
        },
    )
    .await
    .unwrap();
    assert_eq!(res.applied, 1);
    assert!(!src.exists());
    let dst = env.desktop.join("cross.bin");
    assert!(dst.exists());
    assert_eq!(sha256_file(&dst).unwrap(), src_hash);
}

#[tokio::test]
async fn reconcile_after_crash_follows_the_table() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    // State 1: source exists, destination missing -> failed ("interrupted")
    let s1 = env.downloads.join("s1.txt");
    fs::write(&s1, b"s1").unwrap();
    let h1 = sha256_file(&s1).unwrap();

    // State 2: source missing, destination exists with matching size+sha256 -> done
    let d2 = env.desktop.join("s2.txt");
    fs::write(&d2, b"s2-content").unwrap();
    let h2 = sha256_file(&d2).unwrap();

    // State 3a: both exist, destination hash differs -> destination removed, failed ("interrupted")
    let s3a = env.downloads.join("s3a.txt");
    let d3a = env.desktop.join("s3a.txt");
    fs::write(&s3a, b"s3a-real").unwrap();
    fs::write(&d3a, b"partial").unwrap();
    let h3a = sha256_file(&s3a).unwrap();

    // State 3b: both exist, destination hash matches -> source kept, destination removed, failed ("interrupted_after_copy")
    let s3b = env.downloads.join("s3b.txt");
    let d3b = env.desktop.join("s3b.txt");
    fs::write(&s3b, b"s3b-real").unwrap();
    fs::write(&d3b, b"s3b-real").unwrap();
    let h3b = sha256_file(&s3b).unwrap();

    // State 4: neither exists -> failed ("missing")
    let jid = "jr_crash000001".to_owned();
    let journal = JournalRow {
        journal_id: jid.clone(),
        run_id: "rr_crash000001".into(),
        step_id: "a.move".into(),
        user_id: "local:test".into(),
        kind: JournalKind::FileOps,
        label: "crash test".into(),
        status: JournalStatus::Pending,
        created_at: "2026-12-03T00:00:00Z".into(),
        undone_at: None,
    };
    let ops = vec![
        JournalOpRow {
            journal_id: jid.clone(),
            idx: 0,
            op: OpKind::Move,
            src: Some(s1.to_string_lossy().into_owned()),
            dst: Some(env.desktop.join("s1.txt").to_string_lossy().into_owned()),
            src_vpath: Some(VPath::parse_syntax("downloads:/s1.txt").unwrap()),
            dst_vpath: Some(VPath::parse_syntax("desktop:/s1.txt").unwrap()),
            size_bytes: Some(2),
            sha256: Some(h1),
            status: OpStatus::Pending,
            error: None,
        },
        JournalOpRow {
            journal_id: jid.clone(),
            idx: 1,
            op: OpKind::Move,
            src: Some(env.downloads.join("s2.txt").to_string_lossy().into_owned()),
            dst: Some(d2.to_string_lossy().into_owned()),
            src_vpath: Some(VPath::parse_syntax("downloads:/s2.txt").unwrap()),
            dst_vpath: Some(VPath::parse_syntax("desktop:/s2.txt").unwrap()),
            size_bytes: Some(10),
            sha256: Some(h2),
            status: OpStatus::Pending,
            error: None,
        },
        JournalOpRow {
            journal_id: jid.clone(),
            idx: 2,
            op: OpKind::Move,
            src: Some(s3a.to_string_lossy().into_owned()),
            dst: Some(d3a.to_string_lossy().into_owned()),
            src_vpath: Some(VPath::parse_syntax("downloads:/s3a.txt").unwrap()),
            dst_vpath: Some(VPath::parse_syntax("desktop:/s3a.txt").unwrap()),
            size_bytes: Some(8),
            sha256: Some(h3a),
            status: OpStatus::Pending,
            error: None,
        },
        JournalOpRow {
            journal_id: jid.clone(),
            idx: 3,
            op: OpKind::Move,
            src: Some(s3b.to_string_lossy().into_owned()),
            dst: Some(d3b.to_string_lossy().into_owned()),
            src_vpath: Some(VPath::parse_syntax("downloads:/s3b.txt").unwrap()),
            dst_vpath: Some(VPath::parse_syntax("desktop:/s3b.txt").unwrap()),
            size_bytes: Some(8),
            sha256: Some(h3b),
            status: OpStatus::Pending,
            error: None,
        },
        JournalOpRow {
            journal_id: jid.clone(),
            idx: 4,
            op: OpKind::Move,
            src: None,
            dst: None,
            src_vpath: Some(VPath::parse_syntax("downloads:/s4.txt").unwrap()),
            dst_vpath: Some(VPath::parse_syntax("desktop:/s4.txt").unwrap()),
            size_bytes: Some(5),
            sha256: Some("deadbeef".into()),
            status: OpStatus::Pending,
            error: None,
        },
    ];
    store.insert_pending_journal(&journal, &ops).unwrap();

    let count = reconcile_after_crash(&host, &store, &env.quarantine)
        .await
        .unwrap();
    assert_eq!(count, 1);

    let (j_after, ops_after) = store.load_journal(&jid).unwrap().unwrap();
    assert_eq!(j_after.status, JournalStatus::Partial);
    assert_eq!(ops_after[0].status, OpStatus::Failed);
    assert_eq!(ops_after[0].error.as_deref(), Some("interrupted"));
    assert_eq!(ops_after[1].status, OpStatus::Done);
    assert_eq!(ops_after[2].status, OpStatus::Failed);
    assert_eq!(ops_after[2].error.as_deref(), Some("interrupted"));
    assert!(!d3a.exists());
    assert!(s3a.exists());
    assert_eq!(ops_after[3].status, OpStatus::Failed);
    assert_eq!(
        ops_after[3].error.as_deref(),
        Some("interrupted_after_copy")
    );
    assert!(!d3b.exists());
    assert!(s3b.exists());
    assert_eq!(ops_after[4].status, OpStatus::Failed);
    assert_eq!(ops_after[4].error.as_deref(), Some("missing"));
}

#[tokio::test]
async fn rename_rejects_extension_change_and_reserved_names() {
    let env = TempEnv::new();
    let host = env.host();
    fs::write(env.downloads.join("a.pdf"), b"pdf").unwrap();

    let err_ext = plan_batch(
        &host,
        BatchOpKind::Rename,
        vec![BatchRequest::Rename {
            from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
            new_name: "a.exe".into(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap_err();
    assert_eq!(err_ext.code, "invalid_input");

    let err_res = plan_batch(
        &host,
        BatchOpKind::Rename,
        vec![BatchRequest::Rename {
            from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
            new_name: "CON.pdf".into(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap_err();
    assert_eq!(err_res.code, "invalid_input");
}

#[tokio::test]
async fn pin_check_rejects_destination_outside_dest_root() {
    let env = TempEnv::new();
    let host = env.host();
    fs::write(env.downloads.join("a.pdf"), b"pdf").unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/a.pdf").unwrap(),
            dest_dir: VPath::parse_syntax("documents:/Other").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let pins = PlanPins {
        source_root: vec!["downloads".into()],
        dest_root: vec!["desktop:/Projects".into()],
        recipients: vec![],
    };

    let err = check_pins(&pins, &batch).unwrap_err();
    assert_eq!(err.code, "pin_violation");
}

#[tokio::test]
async fn exclude_ops_are_skipped_and_counted() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();

    fs::write(env.downloads.join("a.txt"), b"a").unwrap();
    fs::write(env.downloads.join("b.txt"), b"b").unwrap();

    let batch = plan_batch(
        &host,
        BatchOpKind::Move,
        vec![
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/a.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/b.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
        ],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();

    let res = apply_batch(
        &host,
        &store,
        &batch,
        &[0],
        BatchApplyMeta {
            run_id: "rr_test00000007",
            step_id: "a.move",
            user_id: "local:test",
            label: "Exclude op 0",
        },
    )
    .await
    .unwrap();
    assert_eq!(res.skipped, 1);
    assert_eq!(res.applied, 1);
    assert!(env.downloads.join("a.txt").exists());
    assert!(!env.desktop.join("a.txt").exists());
    assert!(env.desktop.join("b.txt").exists());
}

#[tokio::test]
async fn tools_catalogue_handles_follow_moves_and_retention_purge() {
    let env = TempEnv::new();
    let host = env.host();
    let store = env.store();
    let roots = env.roots();
    fs::write(env.downloads.join("item.pdf"), b"payload").unwrap();

    let mut schema_ctx = SchemaCtx::new();
    let pins = PlanPins {
        source_root: vec!["downloads".into()],
        dest_root: vec!["desktop".into()],
        recipients: vec![],
    };

    // 1. search_files assigns handle f1
    let mut ctx = ToolRunCtx {
        host: &host,
        roots: &roots,
        store: &store,
        pins: &pins,
        schema_ctx: &mut schema_ctx,
        run_id: "rr_tool00000001",
        step_id: "a.scan",
        user_id: "local:test",
        has_content_taint: false,
        bot_id: None,
        thread_id: None,
    };
    let search_out = preview("search_files", json!({ "root": "downloads:/" }), &mut ctx)
        .await
        .unwrap();
    assert!(matches!(search_out, PreviewOutcome::Result { .. }));
    assert!(ctx.schema_ctx.handles.contains_key("f1"));

    // Dynamic schema injects f1 enum
    let move_spec = find_tool("move_files").unwrap();
    let move_schema = (move_spec.schema)(ctx.schema_ctx);
    assert_eq!(
        move_schema["properties"]["groups"]["items"]["properties"]["files"]["items"]["enum"],
        json!(["f1"])
    );

    // 2. move_files preview + apply updates handle f1 to new destination path
    ctx.step_id = "a.move";
    let PreviewOutcome::Approval { prepared, .. } = preview(
        "move_files",
        json!({
            "dest": "desktop:/Sorted",
            "groups": [{ "folder": "Docs", "files": ["f1"] }]
        }),
        &mut ctx,
    )
    .await
    .unwrap() else {
        panic!("expected approval preview");
    };
    let applied = apply("move_files", *prepared, &[], &mut ctx).await.unwrap();
    assert_eq!(applied["ok"], json!(true));
    assert_eq!(
        ctx.schema_ctx.handles.get("f1").unwrap().path.as_str(),
        "desktop:/Sorted/Docs/item.pdf"
    );

    // 3. Policy tier check
    let taint = vec![Taint {
        level: TaintLevel::Content,
        source: TaintSource::File,
        source_ref: "downloads:/item.pdf".into(),
        step_id: "s1".into(),
    }];
    assert_eq!(
        tier_for(Effect::Read, "search_files", &taint, true),
        Tier::None
    );
    assert_eq!(
        tier_for(Effect::Read, "search_files", &taint, false),
        Tier::Safe
    );
    assert_eq!(
        tier_for(Effect::Meta, "undo_last", &taint, true),
        Tier::Confirm
    );
}

#[tokio::test]
async fn retention_purge_removes_only_expired_quarantine() {
    let env = TempEnv::new();
    let store = env.store();

    let old_jid = "jr_old00000002";
    let new_jid = "jr_new00000002";
    fs::create_dir_all(env.quarantine.join(old_jid)).unwrap();
    fs::write(env.quarantine.join(old_jid).join("0__old.txt"), b"old").unwrap();
    fs::create_dir_all(env.quarantine.join(new_jid)).unwrap();
    fs::write(env.quarantine.join(new_jid).join("0__new.txt"), b"new").unwrap();

    store
        .insert_pending_journal(
            &JournalRow {
                journal_id: old_jid.into(),
                run_id: "rr_old".into(),
                step_id: "s1".into(),
                user_id: "local:test".into(),
                kind: JournalKind::FileOps,
                label: "old".into(),
                status: JournalStatus::Applied,
                created_at: "2020-01-01T00:00:00Z".into(),
                undone_at: None,
            },
            &[],
        )
        .unwrap();
    store
        .insert_pending_journal(
            &JournalRow {
                journal_id: new_jid.into(),
                run_id: "rr_new".into(),
                step_id: "s1".into(),
                user_id: "local:test".into(),
                kind: JournalKind::FileOps,
                label: "new".into(),
                status: JournalStatus::Applied,
                created_at: sovereign_agent::ring::now_utc_rfc3339(),
                undone_at: None,
            },
            &[],
        )
        .unwrap();

    let purged = purge_expired(&store, &env.quarantine, 14).await.unwrap();
    assert_eq!(purged, 1);
    assert!(!env.quarantine.join(old_jid).exists());
    assert!(env.quarantine.join(new_jid).exists());
    assert_eq!(
        store.load_journal(old_jid).unwrap().unwrap().0.status,
        JournalStatus::Expired
    );
    assert_eq!(
        store.load_journal(new_jid).unwrap().unwrap().0.status,
        JournalStatus::Applied
    );
}

#[test]
fn vpath_rejects_trailing_dots_spaces_and_reserved_windows_names() {
    for bad in [
        "documents:/Invoices.",
        "documents:/Invoices /file.txt",
        "documents:/sub./file.txt",
        "documents:/CON",
        "documents:/sub/nul.txt",
        "downloads:/LPT1",
    ] {
        assert!(
            VPath::parse_syntax(bad).is_err(),
            "expected VPath syntax rejection for '{bad}'"
        );
    }
}

#[tokio::test]
async fn apply_batch_persists_hash_before_apply_for_crash_reconcile_and_handles_per_op_errors() {
    use async_trait::async_trait;
    use sovereign_agent::ring::{FileMeta, FileOp, OpOutcome, RingError, RingResult, RootInfo};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct PauseAfterCopyHost {
        inner: LocalFileHost,
        moved_on_disk: Arc<AtomicBool>,
        entered_apply: Arc<Notify>,
    }

    #[async_trait]
    impl FileHost for PauseAfterCopyHost {
        async fn roots(&self) -> RingResult<Vec<RootInfo>> {
            self.inner.roots().await
        }
        async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>> {
            self.inner.list(dir, depth, limit).await
        }
        async fn search(
            &self,
            q: &SearchQuery,
        ) -> RingResult<sovereign_agent::ring::SearchOutcome> {
            self.inner.search(q).await
        }
        async fn stat(&self, path: &VPath) -> RingResult<Option<FileMeta>> {
            self.inner.stat(path).await
        }
        async fn hash(&self, path: &VPath) -> RingResult<String> {
            self.inner.hash(path).await
        }
        async fn read(&self, path: &VPath, max_bytes: u64) -> RingResult<Vec<u8>> {
            self.inner.read(path, max_bytes).await
        }
        async fn apply(&self, op: &FileOp) -> RingResult<OpOutcome> {
            let res = self.inner.apply(op).await?;
            if matches!(op, FileOp::Move { .. }) {
                self.moved_on_disk.store(true, Ordering::SeqCst);
                self.entered_apply.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(res)
        }
        async fn undo(&self, op: &sovereign_agent::ring::AppliedOp) -> RingResult<OpOutcome> {
            self.inner.undo(op).await
        }
    }

    // 1. C5-16: Real `apply_batch` crash right after moving file -> Pending row already has sha256!
    let env1 = TempEnv::new();
    let store1 = env1.store();
    fs::write(env1.downloads.join("real.txt"), b"real-payload").unwrap();
    let batch1 = plan_batch(
        &env1.host(),
        BatchOpKind::Move,
        vec![BatchRequest::Move {
            from: VPath::parse_syntax("downloads:/real.txt").unwrap(),
            dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
        }],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();
    let jid1 = batch1.journal_id.clone();
    let host1 = Arc::new(PauseAfterCopyHost {
        inner: env1.host(),
        moved_on_disk: Arc::new(AtomicBool::new(false)),
        entered_apply: Arc::new(Notify::new()),
    });
    let host1_run = Arc::clone(&host1);
    let store1_run = env1.store();
    let h = tokio::spawn(async move {
        let _ = apply_batch(
            host1_run.as_ref(),
            &store1_run,
            &batch1,
            &[],
            BatchApplyMeta {
                run_id: "rr_crash_real",
                step_id: "s1",
                user_id: "local:test",
                label: "real crash",
            },
        )
        .await;
    });
    host1.entered_apply.notified().await;
    h.abort();
    let _ = h.await;
    assert!(host1.moved_on_disk.load(Ordering::SeqCst));

    let count1 = reconcile_after_crash(&env1.host(), &store1, &env1.quarantine)
        .await
        .unwrap();
    assert_eq!(count1, 1);
    let (j1_after, ops1_after) = store1.load_journal(&jid1).unwrap().unwrap();
    assert_eq!(
        ops1_after[0].status,
        OpStatus::Done,
        "op error: {:?}",
        ops1_after[0].error
    );
    assert_eq!(j1_after.status, JournalStatus::Applied);

    // 2. C5-17: Per-op error inside `apply_batch` marks op failed and finalizes journal Partial.
    let env2 = TempEnv::new();
    let store2 = env2.store();
    fs::write(env2.downloads.join("a.txt"), b"aaa").unwrap();
    fs::write(env2.downloads.join("b.txt"), b"bbb").unwrap();
    let batch2 = plan_batch(
        &env2.host(),
        BatchOpKind::Move,
        vec![
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/a.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
            BatchRequest::Move {
                from: VPath::parse_syntax("downloads:/b.txt").unwrap(),
                dest_dir: VPath::parse_syntax("desktop:/").unwrap(),
            },
        ],
        ConflictPolicy::Rename,
    )
    .await
    .unwrap();
    let jid2 = batch2.journal_id.clone();

    struct ErrOnBHost(LocalFileHost);
    #[async_trait]
    impl FileHost for ErrOnBHost {
        async fn roots(&self) -> RingResult<Vec<RootInfo>> {
            self.0.roots().await
        }
        async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>> {
            self.0.list(dir, depth, limit).await
        }
        async fn search(
            &self,
            q: &SearchQuery,
        ) -> RingResult<sovereign_agent::ring::SearchOutcome> {
            self.0.search(q).await
        }
        async fn stat(&self, path: &VPath) -> RingResult<Option<FileMeta>> {
            self.0.stat(path).await
        }
        async fn hash(&self, path: &VPath) -> RingResult<String> {
            if path.as_str().ends_with("b.txt") {
                return Err(RingError::io("simulated sharing violation"));
            }
            self.0.hash(path).await
        }
        async fn read(&self, path: &VPath, max_bytes: u64) -> RingResult<Vec<u8>> {
            self.0.read(path, max_bytes).await
        }
        async fn apply(&self, op: &FileOp) -> RingResult<OpOutcome> {
            self.0.apply(op).await
        }
        async fn undo(&self, op: &sovereign_agent::ring::AppliedOp) -> RingResult<OpOutcome> {
            self.0.undo(op).await
        }
    }

    let apply_res = apply_batch(
        &ErrOnBHost(env2.host()),
        &store2,
        &batch2,
        &[],
        BatchApplyMeta {
            run_id: "rr_partial",
            step_id: "s1",
            user_id: "local:test",
            label: "partial err",
        },
    )
    .await
    .expect("per-op error must not abort apply_batch");
    assert_eq!(apply_res.applied, 1);
    assert_eq!(apply_res.failed.len(), 1);
    assert_eq!(
        store2.load_journal(&jid2).unwrap().unwrap().0.status,
        JournalStatus::Partial
    );
    let undo_res = undo_journal(&env2.host(), &store2, &jid2, "local:test")
        .await
        .unwrap();
    assert_eq!(undo_res.undone, 1);
    assert!(env2.downloads.join("a.txt").exists());
}

#[tokio::test]
async fn crash_reconcile_handles_artifact_copy_and_unavailable_root_without_aborting_startup() {
    let env = TempEnv::new();
    let store = env.store();

    let out_xlsx = env.desktop.join("report.xlsx");
    fs::write(&out_xlsx, b"xlsx-bytes").unwrap();
    let h = sha256_file(&out_xlsx).unwrap();

    store
        .insert_pending_journal(
            &JournalRow {
                journal_id: "jr_art0000001".into(),
                run_id: "rr_art1".into(),
                step_id: "s1".into(),
                user_id: "local:test".into(),
                kind: JournalKind::FileOps,
                label: "artifact copy".into(),
                status: JournalStatus::Pending,
                created_at: "2026-12-03T00:00:00Z".into(),
                undone_at: None,
            },
            &[JournalOpRow {
                journal_id: "jr_art0000001".into(),
                idx: 0,
                op: OpKind::Copy,
                src: None,
                dst: None,
                src_vpath: Some(VPath::parse_syntax("artifact:/art_123").unwrap()),
                dst_vpath: Some(VPath::parse_syntax("desktop:/report.xlsx").unwrap()),
                size_bytes: Some(10),
                sha256: Some(h),
                status: OpStatus::Pending,
                error: None,
            }],
        )
        .unwrap();

    // Missing/unconfigured root (`downloads` vs host with only `desktop`): C5-N02
    let limited_host = LocalFileHost::new(
        RingRoots::from_config(
            &BTreeMap::from([("desktop".into(), env.desktop.to_string_lossy().into_owned())]),
            &env.workspace,
            &[],
        )
        .unwrap(),
        env.quarantine.clone(),
    );
    store
        .insert_pending_journal(
            &JournalRow {
                journal_id: "jr_missroot01".into(),
                run_id: "rr_miss".into(),
                step_id: "s1".into(),
                user_id: "local:test".into(),
                kind: JournalKind::FileOps,
                label: "missing root".into(),
                status: JournalStatus::Pending,
                created_at: "2026-12-03T00:00:00Z".into(),
                undone_at: None,
            },
            &[JournalOpRow {
                journal_id: "jr_missroot01".into(),
                idx: 0,
                op: OpKind::Move,
                src: None,
                dst: None,
                src_vpath: Some(VPath::parse_syntax("downloads:/gone.txt").unwrap()),
                dst_vpath: Some(VPath::parse_syntax("desktop:/gone.txt").unwrap()),
                size_bytes: Some(4),
                sha256: Some("abc".into()),
                status: OpStatus::Pending,
                error: None,
            }],
        )
        .unwrap();

    let count = reconcile_after_crash(&limited_host, &store, &env.quarantine)
        .await
        .expect("reconcile_after_crash must never abort startup on artifact:/ or root_unavailable");
    assert_eq!(count, 2);

    let (j_art, ops_art) = store.load_journal("jr_art0000001").unwrap().unwrap();
    assert_eq!(j_art.status, JournalStatus::Applied);
    assert_eq!(ops_art[0].status, OpStatus::Done);

    let (j_miss, ops_miss) = store.load_journal("jr_missroot01").unwrap().unwrap();
    assert_eq!(j_miss.status, JournalStatus::Partial);
    assert_eq!(ops_miss[0].status, OpStatus::Failed);
    assert_eq!(ops_miss[0].error.as_deref(), Some("root_unavailable"));
}
