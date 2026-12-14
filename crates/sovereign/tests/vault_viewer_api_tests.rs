//! CW-10 viewer + digest HTTP surface: digest trigger, tree/note/backlinks,
//! tags/graph/calendar/search, and the deterministic daily brief.

use reqwest::header::AUTHORIZATION;
use sovereign::audit::AuditStore;
use sovereign::config::{SovereignConfig, VaultConfig};
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::{build_app_services, run_vault_maintenance_once, DaemonAuditSink};
use sovereign_kb::vault::{scan_watched_folder_once, Caller, NewSource, NewUser, VaultDb};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cw10_test_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn spawn_viewer_daemon(
    label: &str,
) -> (
    TempDirGuard,
    String,
    String,
    AppState,
    tokio::task::JoinHandle<()>,
) {
    let tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("space data dir");
    let workspace_root = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./space data dir\"\nworkspace_root = \"./workspace\"\n[vault]\nenabled = true\n",
    )
    .unwrap();
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let services = build_app_services(&cfg, audit, None).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (tmp, format!("http://{addr}"), token, state, handle)
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/coworker/fixtures")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    let mut entries: Vec<_> = fs::read_dir(src).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn add_user(state: &AppState, user_id: &str, groups: Vec<String>, token: &str) {
    state
        .users
        .add_user(
            &NewUser::new(user_id, user_id, groups, vec!["internal".to_owned()], token).unwrap(),
        )
        .unwrap();
}

/// Register + ingest one fixture set in-process (shared vault handle).
fn ingest_set(state: &AppState, set: &str, dir: &Path, scope: &str) {
    let vault = state.vault.as_ref().expect("vault enabled").clone();
    let sink = DaemonAuditSink(state.audit.clone());
    let caller = Caller::workstation_admin();
    let spec = NewSource {
        source_id: format!("src_{set}"),
        kind: "watched_folder".to_owned(),
        location: dir.to_string_lossy().into_owned(),
        scope: scope.to_owned(),
        labels: Vec::new(),
        clearance: "internal".to_owned(),
        retention_days: 90,
    };
    vault.insert_source(&caller, &spec).unwrap();
    scan_watched_folder_once(&vault, &caller, Some(&sink), &spec).unwrap();
}

/// Digest trigger is admin-only, validates, and writes notes.
#[tokio::test]
async fn digest_run_is_admin_gated_and_writes_notes() {
    let (_tmp, base, token, state, handle) = spawn_viewer_daemon("digest_run").await;
    let user_token = "cw10-digest-user-token";
    add_user(
        &state,
        "usr_ops",
        vec!["manufacturing".to_owned()],
        user_token,
    );
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let user = format!("Bearer {user_token}");
    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    ingest_set(&state, "mfg", &dir, "manufacturing");

    let denied = client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &user)
        .json(&serde_json::json!({"scope": "manufacturing", "date": "2026-11-15"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);

    let bad_scope = client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"scope": "nope", "date": "2026-11-15"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_scope.status(), 400);

    let bad_date = client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"scope": "manufacturing", "date": "15-11-2026"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_date.status(), 400);

    let ran: serde_json::Value = client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"scope": "manufacturing", "date": "2026-11-15"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ran["digests_written"], 1);
    assert!(ran["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n == "manufacturing/daily/2026-11-15.md"));
    handle.abort();
}

/// Viewer endpoints serve contract shapes over digested notes.
#[tokio::test]
async fn viewer_endpoints_serve_contract_shapes() {
    let (_tmp, base, token, state, handle) = spawn_viewer_daemon("viewer_shapes").await;
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    ingest_set(&state, "mfg", &dir, "manufacturing");
    for date in ["2026-11-15", "2026-12-04"] {
        let ran = client
            .post(format!("{base}/api/vault/digest/run"))
            .header(AUTHORIZATION, &admin)
            .json(&serde_json::json!({"scope": "manufacturing", "date": date}))
            .send()
            .await
            .unwrap();
        assert_eq!(ran.status(), 200);
    }

    let tree: serde_json::Value = client
        .get(format!("{base}/api/vault/tree?scope=manufacturing"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tree["scopes"].as_array().unwrap().len(), 1);
    let nodes = tree["scopes"][0]["nodes"].as_array().unwrap();
    assert!(nodes
        .iter()
        .any(|n| n["path"] == "manufacturing/daily/2026-11-15.md"
            && n["kind"] == "daily"
            && n["name"] == "2026-11-15.md"));

    let note: serde_json::Value = client
        .get(format!(
            "{base}/api/vault/note?path=manufacturing/daily/2026-11-15.md"
        ))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(note["scope"], "manufacturing");
    assert!(note["content_md"].as_str().unwrap().contains("M-102"));
    assert!(note["content_md"].as_str().unwrap().contains("148.5"));
    assert!(note["links"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l.as_str().unwrap().contains("entities/M-102.md")));
    assert!(note["resolved_links"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["target"] == "manufacturing/entities/M-102.md" && r["resolved"] == true));
    let resolved_get = client
        .get(format!("{base}/api/vault/note?path=entities/M-102.md"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap();
    assert_eq!(resolved_get.status(), 200);
    let resolved_body: serde_json::Value = resolved_get.json().await.unwrap();
    assert_eq!(resolved_body["path"], "manufacturing/entities/M-102.md");
    assert_eq!(note["frontmatter"]["kind"], "daily");
    assert!(!note["sha256"].as_str().unwrap().is_empty());

    let backs: serde_json::Value = client
        .get(format!(
            "{base}/api/vault/backlinks?path=manufacturing/entities/M-102.md"
        ))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(backs["backlinks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["source_path"] == "manufacturing/daily/2026-11-15.md"
            && !b["snippet"].as_str().unwrap().is_empty()));

    let tags: serde_json::Value = client
        .get(format!("{base}/api/vault/tags?scope=manufacturing"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tags["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["tag"] == "daily" && t["count"] == 2));

    let graph: serde_json::Value = client
        .get(format!("{base}/api/vault/graph?scope=manufacturing"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!graph["nodes"].as_array().unwrap().is_empty());
    assert!(graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| !n["title"].as_str().unwrap_or("").trim().is_empty()));
    assert!(graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["kind"] != "daily" && !n["title"].as_str().unwrap_or("").trim().is_empty()));
    assert!(graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["source"] == "manufacturing/daily/2026-11-15.md" && e["kind"] == "wikilink"));
    assert!(graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["degree"].as_u64().unwrap() > 0));

    let cal: serde_json::Value = client
        .get(format!(
            "{base}/api/vault/calendar?month=2026-11&scope=manufacturing"
        ))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cal["month"], "2026-11");
    assert_eq!(cal["days"].as_array().unwrap().len(), 1);
    assert_eq!(cal["days"][0]["date"], "2026-11-15");
    assert!(cal["days"][0]["anomaly_count"].as_u64().unwrap() > 0);

    let hits: serde_json::Value = client
        .get(format!(
            "{base}/api/vault/search?q=M-102&scope=manufacturing&limit=20"
        ))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!hits["hits"].as_array().unwrap().is_empty());
    assert!(hits["hits"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["scope"] == "manufacturing" && h["score"].as_f64().unwrap() > 0.0));
    handle.abort();
}

/// Scope isolation, traversal rejection, and 404s on viewer reads.
#[tokio::test]
async fn viewer_reads_isolated_and_traversal_safe() {
    let (_tmp, base, token, state, handle) = spawn_viewer_daemon("viewer_acl").await;
    let mfg_token = "cw10-acl-mfg-token";
    let out_token = "cw10-acl-out-token";
    add_user(
        &state,
        "usr_mfg",
        vec!["manufacturing".to_owned()],
        mfg_token,
    );
    add_user(&state, "usr_out", vec!["other".to_owned()], out_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    ingest_set(&state, "mfg", &dir, "manufacturing");
    client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"scope": "manufacturing", "date": "2026-11-15"}))
        .send()
        .await
        .unwrap();

    // Member sees; outsider sees nothing anywhere.
    let seen: serde_json::Value = client
        .get(format!("{base}/api/vault/tree"))
        .header(AUTHORIZATION, format!("Bearer {mfg_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!seen["scopes"].as_array().unwrap().is_empty());
    for url in [
        format!("{base}/api/vault/tree"),
        format!("{base}/api/vault/tags"),
        format!("{base}/api/vault/graph"),
        format!("{base}/api/vault/calendar?month=2026-11"),
        format!("{base}/api/vault/search?q=M-102"),
    ] {
        let res: serde_json::Value = client
            .get(&url)
            .header(AUTHORIZATION, format!("Bearer {out_token}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let text = serde_json::to_string(&res).unwrap();
        assert!(!text.contains("M-102"), "{url} leaks to outsider");
        assert!(
            !text.contains("manufacturing/daily"),
            "{url} leaks to outsider"
        );
    }
    let hidden = client
        .get(format!(
            "{base}/api/vault/note?path=manufacturing/daily/2026-11-15.md"
        ))
        .header(AUTHORIZATION, format!("Bearer {out_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(hidden.status(), 404);

    // Traversal attempts fail closed.
    for evil in [
        "manufacturing/../../sovereign.toml",
        "../vault/raw.sqlite",
        "..\\windows\\win.ini",
        "%2e%2e/%2e%2e/secret",
    ] {
        let res = client
            .get(format!("{base}/api/vault/note?path={evil}"))
            .header(AUTHORIZATION, &admin)
            .send()
            .await
            .unwrap();
        assert!(
            res.status() == 400 || res.status() == 404,
            "{evil} -> {}",
            res.status()
        );
    }
    let missing = client
        .get(format!("{base}/api/vault/note?path=manufacturing/nope.md"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    handle.abort();
}

/// Brief: deterministic sections, llm_used false, Caller-filtered.
#[tokio::test]
async fn brief_is_deterministic_without_llm() {
    let (_tmp, base, token, state, handle) = spawn_viewer_daemon("brief_api").await;
    let out_token = "cw10-brief-out-token";
    add_user(&state, "usr_out", vec!["other".to_owned()], out_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    ingest_set(&state, "mfg", &dir, "manufacturing");
    client
        .post(format!("{base}/api/vault/digest/run"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"scope": "manufacturing", "date": "2026-11-15"}))
        .send()
        .await
        .unwrap();

    let first: serde_json::Value = client
        .get(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second: serde_json::Value = client
        .get(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["date"], "2026-11-15");
    assert_eq!(first["llm_used"], false);
    assert_eq!(first["sections"], second["sections"]);
    let text = serde_json::to_string(&first["sections"]).unwrap();
    assert!(text.contains("M-102"), "brief names the anomalous entity");
    assert!(
        text.contains("manufacturing/daily/2026-11-15.md"),
        "brief links the note"
    );

    let hidden: serde_json::Value = client
        .get(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, format!("Bearer {out_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hidden["llm_used"], false);
    assert!(!serde_json::to_string(&hidden["sections"])
        .unwrap()
        .contains("M-102"));

    let bad = client
        .get(format!("{base}/api/inbox/brief?date=tomorrow"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    handle.abort();
}

/// Scheduler runs the digest once per scope+day when past digest_time.
#[tokio::test]
async fn scheduler_runs_daily_digest_once_per_scope() {
    let tmp = TempDirGuard::new("sched_digest");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let dir = tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    let db_path = data_dir.join("vault/raw.sqlite");
    let db = VaultDb::open(&db_path).unwrap();
    let audit = Arc::new(AuditStore::open(&tmp.path().join("audit-data")).unwrap());
    let caller = Caller::workstation_admin();
    let spec = NewSource {
        source_id: "src_mfg".to_owned(),
        kind: "watched_folder".to_owned(),
        location: dir.to_string_lossy().into_owned(),
        scope: "manufacturing".to_owned(),
        labels: Vec::new(),
        clearance: "internal".to_owned(),
        retention_days: 90,
    };
    db.insert_source(&caller, &spec).unwrap();
    let sink = DaemonAuditSink(audit.clone());
    scan_watched_folder_once(&db, &caller, Some(&sink), &spec).unwrap();
    // The scheduler digests local today (past 00:00 always due). Fixture
    // data predates today, so the run covers an empty window but still
    // writes notes and records completion exactly once.
    let cfg = VaultConfig {
        enabled: true,
        raw_db: db_path,
        notes_dir: data_dir.join("vault/notes"),
        domain_file: data_dir.join("vault/domain.toml"),
        digest_time: "00:00".to_owned(),
        drop_folder: None,
        watched_folders: Vec::new(),
        poll_interval_secs: 30,
        retention_days: 90,
        label_packs: Vec::new(),
        external_export_scopes: Vec::new(),
        export_root: data_dir.join("vault/exports"),
        label_packs_dir: data_dir.join("label-packs"),
    };
    let first = run_vault_maintenance_once(&db, &cfg, Some(&sink), false).unwrap();
    assert!(first.digest_scopes >= 1, "scheduler must run the digest");
    let second = run_vault_maintenance_once(&db, &cfg, Some(&sink), false).unwrap();
    assert_eq!(second.digest_scopes, 0, "digest must not rerun same day");
}

#[tokio::test]
async fn w3_x05_put_inbox_brief_persists_edited_brief_per_caller_and_date() {
    let (_tmp, base, token, state, handle) = spawn_viewer_daemon("x05_put_brief").await;
    let out_token = "x05-other-user-token";
    add_user(&state, "usr_other", vec!["other".to_owned()], out_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");

    let edited_payload = serde_json::json!({
        "date": "2026-11-15",
        "sections": [
            {
                "title": "manufacturing",
                "bullets": [
                    {
                        "text": "Owner edited brief line for shift handoff",
                        "ref": "manufacturing/daily/2026-11-15.md"
                    }
                ]
            }
        ]
    });

    // 1. PUT /api/inbox/brief saves edited brief JSON to disk + cache.
    let put_resp = client
        .put(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, &admin)
        .json(&edited_payload)
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);
    let put_json: serde_json::Value = put_resp.json().await.unwrap();
    assert_eq!(put_json["date"], "2026-11-15");
    assert_eq!(put_json["llm_used"], false);
    assert_eq!(
        put_json["sections"][0]["bullets"][0]["text"],
        "Owner edited brief line for shift handoff"
    );

    // 2. Evict in-memory cache so GET proves persistence under data_dir/inbox_briefs.
    if let Ok(mut cache) = state.brief_cache.lock() {
        cache.clear();
    }
    let get_resp: serde_json::Value = client
        .get(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(get_resp["date"], "2026-11-15");
    assert_eq!(get_resp["llm_used"], false);
    assert_eq!(
        get_resp["sections"][0]["bullets"][0]["text"],
        "Owner edited brief line for shift handoff"
    );

    // 3. Another caller does not see admin's saved brief edit.
    let other_resp: serde_json::Value = client
        .get(format!("{base}/api/inbox/brief?date=2026-11-15"))
        .header(AUTHORIZATION, format!("Bearer {out_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!serde_json::to_string(&other_resp["sections"])
        .unwrap()
        .contains("Owner edited brief line"));

    // 4. Invalid date returns 400.
    let bad = client
        .put(format!("{base}/api/inbox/brief?date=../evil"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({ "sections": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    handle.abort();
}
