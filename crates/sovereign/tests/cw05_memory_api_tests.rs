use axum::Router;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::ring_api::coworker_router;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::{build_app_services, workstation_user_id};
use sovereign_agent::ring::UpsertThreadDocInput;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct ApiTestServer {
    base: String,
    token: String,
    store: Arc<sovereign_agent::ring::RingStore>,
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

async fn spawn_cw05_server(label: &str) -> ApiTestServer {
    let root =
        std::env::temp_dir().join(format!("maos_cw05_api_{label}_{}", Uuid::new_v4().simple()));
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
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Coordinator\"\ndescription = \"Coordinates tasks\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Coordinate.\"\n",
    )
    .unwrap();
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
    let ring_store = Arc::clone(&services.ring.as_ref().unwrap().store);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);

    let app = Router::new()
        .nest(
            "/api",
            coworker_router(state.clone()).with_state(state.clone()),
        )
        .merge(build_router(state));

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    ApiTestServer {
        base: format!("http://{addr}"),
        token,
        store: ring_store,
        _root: root,
        key_cleanup,
        handle,
    }
}

#[tokio::test]
async fn memory_v2_grouped_patch_journal_undo_and_thread_files_routes() {
    let srv = spawn_cw05_server("routes").await;
    let client = reqwest::Client::new();

    // 1. POST /api/memory (about_me & coworker)
    let resp_a = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "target": "about_me",
            "kind": "preference",
            "key": "tone",
            "value": "Concise bullet replies"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_a.status(), StatusCode::CREATED);

    let resp_c = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "target": "coworker",
            "bot_id": "analyst",
            "kind": "fact",
            "key": "fiscal_q4",
            "value": "Ends March 31",
            "inclusion": "relevant"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_c.status(), StatusCode::CREATED);
    let body_c: Value = resp_c.json().await.unwrap();
    let item_id = body_c["item"]["id"].as_i64().unwrap();
    let add_jid = body_c["journal_id"].as_str().unwrap().to_owned();

    // 2. PATCH /api/memory/{id} flips inclusion to 'always' & updates value
    let patched = client
        .patch(format!("{}/api/memory/{item_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "value": "Ends March 31 annually",
            "inclusion": "always"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    let patched_body: Value = patched.json().await.unwrap();
    let patch_jid = patched_body["journal_id"].as_str().unwrap().to_owned();

    // 3. GET /api/memory returns grouped shape + stats
    let listed: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["about_me"].as_array().unwrap().len(), 1);
    assert_eq!(
        listed["coworker_memory"]["always"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(listed["coworker_memory"]["relevant"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(listed["stats"]["about_me_cap"], json!(1400));
    assert_eq!(listed["stats"]["coworker_cap"], json!(2400));

    // 4. Exceeding about_me 1400 cap returns 409 memory_full
    let over = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "target": "about_me",
            "kind": "preference",
            "key": "too_long",
            "value": "x".repeat(1450)
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(over.status(), StatusCode::CONFLICT);
    let over_body: Value = over.json().await.unwrap();
    assert!(over_body["error"]
        .as_str()
        .unwrap()
        .starts_with("memory_full:"));

    // 5. Undo patch via POST /api/memory/undo/{journal_id}
    let undo_resp = client
        .post(format!("{}/api/memory/undo/{patch_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(undo_resp.status(), StatusCode::OK);
    let listed_after_undo: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed_after_undo["coworker_memory"]["always"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        listed_after_undo["coworker_memory"]["relevant"][0]["value"],
        json!("Ends March 31")
    );

    // Double undo returns 409 not_undoable
    let double_undo = client
        .post(format!("{}/api/memory/undo/{patch_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(double_undo.status(), StatusCode::CONFLICT);

    // 6. GET /api/memory/journal lists entries
    let journal: Value = client
        .get(format!("{}/api/memory/journal?limit=20", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(journal["entries"].as_array().unwrap().len() >= 3);
    let _ = add_jid;

    // 7. DELETE /api/memory/{id}
    let del = client
        .delete(format!("{}/api/memory/{item_id}?target=coworker", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);

    // 8. GET /api/threads/{id}/files returns thread doc list (CONTRACTS §5.6)
    let ws_user = workstation_user_id();
    let (tid, _) = srv
        .store
        .create_or_resolve_thread(&ws_user, None, "Files")
        .unwrap();
    srv.store
        .upsert_thread_doc(&UpsertThreadDocInput {
            thread_id: &tid,
            user_id: &ws_user,
            vpath: "desktop:/memo.txt",
            name: "memo.txt",
            kind: "txt",
            role: "read",
            sha256: "abc123",
            extracted_text: "hello",
            tainted: false,
        })
        .unwrap();
    let files: Value = client
        .get(format!("{}/api/threads/{tid}/files", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(files["thread_id"], json!(tid));
    assert_eq!(files["files"].as_array().unwrap().len(), 1);
    assert_eq!(files["files"][0]["name"], json!("memo.txt"));

    // 9. Backward compatibility: GET /api/ring/memory still returns {"items": ...}
    let legacy_mem: Value = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(legacy_mem.get("items").is_some());
}
