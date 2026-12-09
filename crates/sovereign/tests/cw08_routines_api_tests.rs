use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::build_app_services;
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
