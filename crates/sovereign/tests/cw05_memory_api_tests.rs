use axum::body::Body;
use axum::http::Request;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::ring_api::coworker_router;
use sovereign::server::{
    build_app_state, build_router, generate_session_token, resolve_caller_from_token, AppState,
};
use sovereign::services::{build_app_services, workstation_user_id};
use sovereign_agent::ring::UpsertThreadDocInput;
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
    store: Arc<sovereign_agent::ring::RingStore>,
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
    let users = Arc::clone(&services.users);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);

    async fn test_auth(
        axum::extract::State(st): axum::extract::State<AppState>,
        mut req: Request<Body>,
        next: Next,
    ) -> Response {
        let tok = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        match tok.and_then(|t| resolve_caller_from_token(&st.users, &st.token, t)) {
            Some(c) => {
                req.extensions_mut().insert(c);
                next.run(req).await
            }
            None => (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({ "error": "unauthorized" })),
            )
                .into_response(),
        }
    }

    let app = Router::new()
        .nest(
            "/api",
            coworker_router(state.clone())
                .layer(middleware::from_fn_with_state(state.clone(), test_auth))
                .with_state(state.clone()),
        )
        .merge(build_router(state));

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    ApiTestServer {
        base: format!("http://{addr}"),
        token,
        store: ring_store,
        users,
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

    // 9. Backward compatibility + A6 2400 cap on legacy /api/ring/memory.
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

    // Fill legacy /api/ring/memory to near 2400 then exceed 2400 -> 409 memory_full
    let ok_legacy = client
        .post(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "kind": "fact",
            "key": "legacy_big",
            "value": "L".repeat(2350),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_legacy.status(), StatusCode::OK);
    let full_legacy = client
        .post(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "kind": "fact",
            "key": "legacy_overflow",
            "value": "O".repeat(100),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(full_legacy.status(), StatusCode::CONFLICT);
    let full_body: Value = full_legacy.json().await.unwrap();
    assert!(full_body["error"]
        .as_str()
        .unwrap()
        .starts_with("memory_full:"));
}

#[tokio::test]
async fn cw05_reopen_8_coworker_router_enforces_caller_isolation_and_auth() {
    let srv = spawn_cw05_server("caller_iso").await;
    let client = reqwest::Client::new();

    // Create two non-admin users in ring_users
    let tok_alice = "tok_alice_cw05_iso";
    let tok_bob = "tok_bob_cw05_iso";
    srv.users
        .add_user(
            &NewUser::new(
                "usr_alice",
                "Alice",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                tok_alice,
            )
            .unwrap(),
        )
        .unwrap();
    srv.users
        .add_user(
            &NewUser::new(
                "usr_bob",
                "Bob",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                tok_bob,
            )
            .unwrap(),
        )
        .unwrap();

    // Unauthenticated /api/memory rejected with 401
    let unauth = client
        .get(format!("{}/api/memory", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Alice stores memory & thread file using her non-admin bearer token
    let post_a = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({
            "target": "coworker",
            "bot_id": "analyst",
            "kind": "fact",
            "key": "alice_only",
            "value": "Alice private rule"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(post_a.status(), StatusCode::CREATED);
    let body_a: Value = post_a.json().await.unwrap();
    let alice_id = body_a["item"]["id"].as_i64().unwrap();
    let alice_jid = body_a["journal_id"].as_str().unwrap().to_owned();

    let (alice_tid, _) = srv
        .store
        .create_or_resolve_thread("usr_alice", None, "Alice docs")
        .unwrap();
    srv.store
        .upsert_thread_doc(&UpsertThreadDocInput {
            thread_id: &alice_tid,
            user_id: "usr_alice",
            vpath: "desktop:/alice.txt",
            name: "alice.txt",
            kind: "txt",
            role: "read",
            sha256: "alice_sha",
            extracted_text: "Alice secret text",
            tainted: false,
        })
        .unwrap();

    // Bob sees 0 of Alice's memories/journals and cannot patch/delete/undo/read files
    let bob_mem: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(bob_mem["coworker_memory"]["always"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(bob_mem["coworker_memory"]["relevant"]
        .as_array()
        .unwrap()
        .is_empty());

    let bob_patch = client
        .patch(format!("{}/api/memory/{alice_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .json(&json!({ "value": "hijack" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_patch.status(), StatusCode::NOT_FOUND);

    let bob_undo = client
        .post(format!("{}/api/memory/undo/{alice_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_undo.status(), StatusCode::NOT_FOUND);

    let bob_files = client
        .get(format!("{}/api/threads/{alice_tid}/files", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_files.status(), StatusCode::FORBIDDEN);

    let bob_del = client
        .delete(format!(
            "{}/api/memory/{alice_id}?target=coworker",
            srv.base
        ))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

    let bob_journal: Value = client
        .get(format!("{}/api/memory/journal?limit=20", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(bob_journal["entries"].as_array().unwrap().is_empty());
}
