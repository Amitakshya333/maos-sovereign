use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::{build_app_services, workstation_user_id};
use sovereign_agent::ArtifactRegistry;
use sovereign_agent::ring::{RingStore, UpsertThreadDocInput};
use sovereign_types::{Artifact, ArtifactKind};
use sovereign_kb::vault::{NewUser, UserStore};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct ApiTestServer {
    base: String,
    token: String,
    users: Arc<UserStore>,
    store: Arc<RingStore>,
    artifacts: Arc<ArtifactRegistry>,
    _root: PathBuf,
    key_cleanup: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for ApiTestServer {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_file(&self.key_cleanup);
        let _ = fs::remove_dir_all(&self._root);
    }
}

async fn spawn_cw08_server(label: &str) -> ApiTestServer {
    let root =
        std::env::temp_dir().join(format!("maos_cw08_api_{label}_{}", Uuid::new_v4().simple()));
    let data_dir = root.join("data");
    let workspace = root.join("ws");
    let bots_dir = root.join("bots");
    let recipes_dir = root.join("recipes");
    let downloads = root.join("roots").join("downloads");
    let desktop = root.join("roots").join("desktop");
    let documents = root.join("roots").join("documents");
    for d in [
        &data_dir,
        &workspace,
        &bots_dir,
        &recipes_dir,
        &downloads,
        &desktop,
        &documents,
    ] {
        fs::create_dir_all(d).unwrap();
    }

    fs::write(
        bots_dir.join("analyst.toml"),
        "id = \"analyst\"\nname = \"Analyst\"\ndescription = \"Analyzes files\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Analyze.\"\n",
    )
    .unwrap();

    let cfg_path = root.join("sovereign.toml");
    fs::write(
        &cfg_path,
        r#"[server]
bind_host = "127.0.0.1"
port = 0
data_dir = "./data"
workspace_root = "./ws"
bots_dir = "./bots"

[ring]
enabled = true
recipes_dir = "./recipes"

[ring.roots]
downloads = "./roots/downloads"
desktop = "./roots/desktop"
documents = "./roots/documents"
"#,
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let key_cleanup = audit.key_path().to_path_buf();
    audit.append(json!({ "kind": "test_boot" })).unwrap();

    let services = build_app_services(&cfg, audit, None).unwrap();
    let users = Arc::clone(&services.users);
    let store = services
        .ring
        .as_ref()
        .expect("ring must be enabled in test config")
        .store
        .clone();
    let artifacts = Arc::clone(&services.artifacts);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    ApiTestServer {
        base: format!("http://{addr}"),
        token,
        users,
        store,
        artifacts,
        _root: root,
        key_cleanup,
        handle,
    }
}

#[tokio::test]
async fn routines_api_crud_trigger_runs_auth_and_caller_isolation() {
    let srv = spawn_cw08_server("crud").await;
    let client = reqwest::Client::new();

    // Unauthenticated requests reject with 401.
    let unauth = client
        .get(format!("{}/api/routines", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Admin creates a routine via POST /api/routines.
    let created = client
        .post(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "bot_id": "analyst",
            "title_sentence": "Check daily summary",
            "trigger_kind": "schedule",
            "schedule": "daily 09:00",
            "recipe_id": "answer_only",
            "mode": "tell",
            "missed_policy": "run_once",
            "overlap_policy": "skip",
            "run_location": "thread"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let body: Value = created.json().await.unwrap();
    let rtn_id = body["routine"]["id"].as_str().unwrap().to_owned();
    assert_eq!(body["routine"]["missed_policy"], "run_once");

    // GET /api/routines lists it for caller, filtered by bot_id.
    let listed: Value = client
        .get(format!("{}/api/routines?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["routines"].as_array().unwrap().len(), 1);

    // PATCH /api/routines/{id} toggles enabled & schedule.
    let patched = client
        .patch(format!("{}/api/routines/{rtn_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "enabled": false,
            "schedule": "every 15m",
            "missed_policy": "catch_up"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    let patched_body: Value = patched.json().await.unwrap();
    assert_eq!(patched_body["routine"]["enabled"], false);
    assert_eq!(patched_body["routine"]["schedule"], "every 15m");
    assert_eq!(patched_body["routine"]["missed_policy"], "catch_up");

    // Second user sees empty /api/routines and gets 404 on admin's routine.
    let bob_token = "bob-secret-token-01";
    srv.users
        .add_user(
            &NewUser::new(
                "usr_bob",
                "Bob",
                Vec::new(),
                vec!["internal".into()],
                bob_token,
            )
            .unwrap(),
        )
        .unwrap();
    let bob_list: Value = client
        .get(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, format!("Bearer {bob_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_list["routines"].as_array().unwrap().len(), 0);
    let bob_patch = client
        .patch(format!("{}/api/routines/{rtn_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {bob_token}"))
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_patch.status(), StatusCode::NOT_FOUND);

    // POST /api/routines/{id}/run triggers an immediate run and GET /api/routines/{id}/runs returns it.
    let run_resp = client
        .post(format!("{}/api/routines/{rtn_id}/run", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert!(run_resp.status().is_success());
    let run_body: Value = run_resp.json().await.unwrap();
    assert_eq!(run_body["routine_run"]["routine_id"], rtn_id);

    let runs_resp: Value = client
        .get(format!("{}/api/routines/{rtn_id}/runs?limit=20", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(runs_resp["runs"].as_array().unwrap().len(), 1);

    // DELETE /api/routines/{id} removes it.
    let del_resp = client
        .delete(format!("{}/api/routines/{rtn_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    let del_body: Value = del_resp.json().await.unwrap();
    assert_eq!(del_body["deleted"], true);
}

fn cw08_ws_user() -> String {
    workstation_user_id()
}

fn cw08_seed_thread_doc(store: &RingStore, user_id: &str, title: &str, name: &str) {
    let (tid, _) = store
        .create_or_resolve_thread(user_id, None, title)
        .unwrap();
    store
        .upsert_thread_doc(&UpsertThreadDocInput {
            thread_id: &tid,
            user_id,
            vpath: &format!("workspace:/{name}"),
            name,
            kind: "md",
            role: "read",
            sha256: "abc123",
            extracted_text: "hello",
            tainted: false,
        })
        .unwrap();
}

#[tokio::test]
async fn library_files_aggregates_all_threads_with_pagination_and_isolation() {
    let srv = spawn_cw08_server("library-files").await;
    let client = reqwest::Client::new();
    let ws_user = cw08_ws_user();

    // Ten threads with one doc each: the old UI sliced to the first 8 threads.
    for i in 0..10 {
        cw08_seed_thread_doc(
            &srv.store,
            &ws_user,
            &format!("Thread {i}"),
            &format!("doc{i:02}.md"),
        );
    }

    // Two artifacts: one unowned (admin-only), one owned by bob.
    let art_dir = srv.artifacts.artifacts_dir().to_path_buf();
    std::fs::write(art_dir.join("r_public.xlsx"), b"PK\x03\x04").unwrap();
    std::fs::write(art_dir.join("r_bob.xlsx"), b"PK\x03\x04").unwrap();
    srv.artifacts
        .register(
            Artifact {
                id: String::new(),
                kind: ArtifactKind::Xlsx,
                path: art_dir.join("r_public.xlsx").to_string_lossy().into_owned(),
                sha256: "aaa".to_owned(),
                owner_user_id: None,
            },
            None,
        )
        .unwrap();
    srv.artifacts
        .register_for_owner(
            Artifact {
                id: String::new(),
                kind: ArtifactKind::Xlsx,
                path: art_dir.join("r_bob.xlsx").to_string_lossy().into_owned(),
                sha256: "bbb".to_owned(),
                owner_user_id: None,
            },
            None,
            Some("usr_bob"),
        )
        .unwrap();

    // Bob (non-admin) with one thread + one doc of his own.
    let bob_token = "bob-files-tok";
    srv.users
        .add_user(
            &NewUser::new("usr_bob", "Bob", Vec::new(), vec!["internal".into()], bob_token)
                .unwrap(),
        )
        .unwrap();
    let (bob_tid, _) = srv
        .store
        .create_or_resolve_thread("usr_bob", None, "Bob thread")
        .unwrap();
    srv.store
        .upsert_thread_doc(&UpsertThreadDocInput {
            thread_id: &bob_tid,
            user_id: "usr_bob",
            vpath: "workspace:/bob.md",
            name: "bob.md",
            kind: "md",
            role: "read",
            sha256: "ccc",
            extracted_text: "hello",
            tainted: false,
        })
        .unwrap();

    // Unauthenticated is rejected.
    let unauth = client
        .get(format!("{}/api/ring/files", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Admin sees all 10 docs (NOT capped at 8 threads) + 2 artifacts, with shape intact.
    let all: Value = client
        .get(format!("{}/api/ring/files", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all["count"], 12);
    assert_eq!(all["total"], 12);
    let files = all["files"].as_array().unwrap();
    assert_eq!(files.len(), 12);
    assert!(files.iter().all(|f| f.get("id").is_some()
        && f.get("name").is_some()
        && f.get("kind").is_some()
        && f.get("vpath").is_some()
        && f.get("bot_id").is_some()
        && f.get("created_at").is_some()
        && f.get("thread_id").is_some()
        && f.get("role").is_some()));
    assert!(files.iter().any(|f| f["name"] == "doc09.md"));
    let arts: Vec<&Value> = files
        .iter()
        .filter(|f| !f.get("artifact_id").map(|v| v.is_null()).unwrap_or(true))
        .collect();
    assert_eq!(arts.len(), 2);

    // Pagination: disjoint pages, stable total.
    let page1: Value = client
        .get(format!("{}/api/ring/files?limit=5", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page1["files"].as_array().unwrap().len(), 5);
    assert_eq!(page1["total"], 12);
    let page2: Value = client
        .get(format!("{}/api/ring/files?limit=5&offset=5", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids1: Vec<&str> = page1["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    let ids2: Vec<&str> = page2["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert!(ids1.iter().all(|id| !ids2.contains(id)));

    // Bob sees only his own doc + his own artifact.
    let bob_files: Value = client
        .get(format!("{}/api/ring/files", srv.base))
        .header(AUTHORIZATION, format!("Bearer {bob_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_files["total"], 2);
    assert!(bob_files["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["name"] == "bob.md"
            || !f.get("artifact_id").map(|v| v.is_null()).unwrap_or(true)));
    assert!(bob_files["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["name"] != "doc00.md"));
}

#[tokio::test]
async fn routines_create_accepts_missing_and_freeform_recipe() {
    let srv = spawn_cw08_server("routine-recipe").await;
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", srv.token);

    // Missing recipe_id defaults to freeform.
    let missing: Value = client
        .post(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({
            "bot_id": "analyst",
            "title_sentence": "Check daily summary",
            "trigger_kind": "schedule",
            "schedule": "daily 09:00",
            "mode": "tell"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missing["routine"]["recipe_id"], "freeform");

    // Explicit unknown recipe_id passes through unchanged (no silent forcing).
    let custom: Value = client
        .post(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({
            "bot_id": "analyst",
            "title_sentence": "Check daily summary",
            "trigger_kind": "schedule",
            "schedule": "daily 09:00",
            "mode": "tell",
            "recipe_id": "my-custom-pack"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(custom["routine"]["recipe_id"], "my-custom-pack");

    // Explicit known recipe_id keeps working (existing contract).
    let known: Value = client
        .post(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({
            "bot_id": "analyst",
            "title_sentence": "Check daily summary",
            "trigger_kind": "schedule",
            "schedule": "daily 09:00",
            "mode": "tell",
            "recipe_id": "file_organize"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(known["routine"]["recipe_id"], "file_organize");
}
