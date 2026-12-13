use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::{build_app_services, workstation_user_id};
use sovereign_agent::ring::{AutoApprove, RunMode, RunRow, RunStatus, UpsertThreadDocInput};
use sovereign_agent::AgentLlm;
use sovereign_kb::vault::{NewUser, UserStore};
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole, Result as SovResult};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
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
    spawn_cw05_server_with_llm(label, None).await
}

async fn spawn_cw05_server_with_llm(
    label: &str,
    llm_override: Option<Arc<dyn AgentLlm>>,
) -> ApiTestServer {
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

    let services = build_app_services(&cfg, audit, llm_override).unwrap();
    let ring_store = Arc::clone(&services.ring.as_ref().unwrap().store);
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

    // Unauthenticated /api/memory & /api/threads/{id}/files rejected with 401 by real require_auth
    let unauth = client
        .get(format!("{}/api/memory", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let unauth_post = client
        .post(format!("{}/api/memory", srv.base))
        .json(&json!({ "target": "coworker", "kind": "fact", "key": "k", "value": "v" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_post.status(), StatusCode::UNAUTHORIZED);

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
    assert_eq!(bob_files.status(), StatusCode::NOT_FOUND);

    let alice_files = client
        .get(format!("{}/api/threads/{alice_tid}/files", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(alice_files.status(), StatusCode::OK);
    let alice_files_body: Value = alice_files.json().await.unwrap();
    assert_eq!(alice_files_body["thread_id"], json!(alice_tid));
    assert_eq!(alice_files_body["files"][0]["name"], json!("alice.txt"));

    // CW-11: /api/ring/memory is per-caller (temporary admin gate removed). Alice writes
    // one ring-memory item, reads it back, and Bob sees zero of her items.
    let alice_ring_before: Value = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let before_n = alice_ring_before["items"].as_array().unwrap().len();
    let alice_ring_post = client
        .post(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "kind": "fact", "key": "alice-ring-key", "value": "alice-ring-value" }))
        .send()
        .await
        .unwrap();
    assert_eq!(alice_ring_post.status(), StatusCode::OK);
    let alice_legacy = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(alice_legacy.status(), StatusCode::OK);
    let alice_ring_items: Value = alice_legacy.json().await.unwrap();
    assert_eq!(
        alice_ring_items["items"].as_array().unwrap().len(),
        before_n + 1
    );
    assert!(alice_ring_items["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["key"] == json!("alice-ring-key")));
    let bob_legacy = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_legacy.status(), StatusCode::OK);
    let bob_ring_items: Value = bob_legacy.json().await.unwrap();
    assert_eq!(bob_ring_items["items"].as_array().unwrap().len(), 0);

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

struct MockCaptureLlm {
    responses: Mutex<VecDeque<String>>,
}

#[async_trait::async_trait]
impl AgentLlm for MockCaptureLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _options: CompletionOptions,
        _delta_tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let content = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| r#"{"ops":[]}"#.to_owned());
        Ok(CompletionResponse {
            content,
            tool_calls: Vec::new(),
            model: "mock-capture".to_owned(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        })
    }
}

#[tokio::test]
async fn cw05_reopen_close_thread_route_captures_and_enforces_caller() {
    let llm: Arc<dyn AgentLlm> = Arc::new(MockCaptureLlm {
        responses: Mutex::new(VecDeque::from(vec![json!({
            "ops": [{
                "kind": "preference",
                "key": "csv_delim",
                "line": "Semicolon CSV delimiter",
                "quote": "Use semicolon CSV delimiter"
            }]
        })
        .to_string()])),
    });
    let srv = spawn_cw05_server_with_llm("close_thread", Some(llm)).await;
    let client = reqwest::Client::new();

    let tok_alice = "tok_alice_close_cw05";
    let tok_bob = "tok_bob_close_cw05";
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

    let (alice_tid, _) = srv
        .store
        .create_or_resolve_thread("usr_alice", None, "Close API thread")
        .unwrap();
    srv.store
        .insert_run(&RunRow {
            run_id: "rr_api_close_1".to_owned(),
            user_id: "usr_alice".to_owned(),
            client: "gui".to_owned(),
            prompt: "Use semicolon CSV delimiter".to_owned(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::Safe,
            status: RunStatus::Completed,
            route_kind: Some("chat".to_owned()),
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: None,
            summary: Some("Got it".to_owned()),
            created_at: "2026-12-08T11:00:00Z".to_owned(),
            updated_at: "2026-12-08T11:00:01Z".to_owned(),
            finished_at: Some("2026-12-08T11:00:01Z".to_owned()),
            thread_id: Some(alice_tid.clone()),
            turn_index: 0,
            thinking_summary: None,
        })
        .unwrap();

    // 1. Unauthenticated -> 401
    let unauth = client
        .post(format!("{}/api/threads/{alice_tid}/close", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. Different user (Bob) -> 404 not_found (do not leak existence across callers)
    let bob_close = client
        .post(format!("{}/api/threads/{alice_tid}/close", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_close.status(), StatusCode::NOT_FOUND);

    // 3. Missing thread -> 404
    let missing_close = client
        .post(format!("{}/api/threads/thr_missing/close", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_close.status(), StatusCode::NOT_FOUND);

    // 4. Alice closes her own thread -> 200 and captures memory immediately
    let ok_close = client
        .post(format!("{}/api/threads/{alice_tid}/close", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_close.status(), StatusCode::OK);
    let close_body: Value = ok_close.json().await.unwrap();
    assert_eq!(close_body["ok"], json!(true));
    assert_eq!(close_body["thread_id"], json!(alice_tid));
    assert_eq!(close_body["captured"], json!(1));

    let alice_mem: Value = client
        .get(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        alice_mem["coworker_memory"]["relevant"][0]["key"],
        json!("csv_delim")
    );
}

#[tokio::test]
async fn inbox_api_routes_list_resolve_enforce_strict_and_unknown_api_404s() {
    let srv = spawn_cw05_server_with_llm("inbox_api", None).await;
    let client = reqwest::Client::new();

    let tok_alice = "tok_alice_inbox_api";
    let tok_bob = "tok_bob_inbox_api";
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

    let strict_card = srv
        .store
        .insert_card(
            None,
            None,
            "usr_alice",
            "approval",
            Some("appr_email_inbox"),
            None,
            &json!({
                "tier": "strict",
                "tool": "email_send",
                "preview": { "kind": "email", "to": "ops@plant.local", "subject": "Status" }
            })
            .to_string(),
        )
        .unwrap();
    let item_id = srv
        .store
        .insert_inbox_item(
            None,
            "usr_alice",
            "needs_you",
            "run",
            None,
            None,
            None,
            Some(&strict_card.card_id),
            "Send outbound email",
            "Approve draft",
            &json!({
                "card_id": strict_card.card_id,
                "tier": "strict",
                "preview": { "kind": "email" }
            })
            .to_string(),
        )
        .unwrap();

    // 1. Unknown /api route must return 404 JSON, never index.html 200.
    let unknown = client
        .get(format!("{}/api/does_not_exist_probe", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let unknown_json: Value = unknown.json().await.unwrap();
    assert!(unknown_json["error"]
        .as_str()
        .unwrap_or("")
        .contains("not_found"));

    // 2. Bob sees 0 of Alice's inbox items and gets 403 when trying to resolve hers.
    let bob_list: Value = client
        .get(format!("{}/api/inbox?limit=50", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_list["items"].as_array().unwrap().len(), 0);
    let bob_resolve = client
        .post(format!("{}/api/inbox/{item_id}/resolve", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .json(&json!({ "action": "dismiss" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_resolve.status(), StatusCode::FORBIDDEN);

    // 3. Alice lists her item (ref_json serialized as JSON object) and approve_always is 403 on strict email.
    let alice_list: Value = client
        .get(format!("{}/api/inbox?tab=needs_you", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(alice_list["counts"]["needs_you"], json!(1));
    assert_eq!(alice_list["items"][0]["item_id"], json!(item_id));
    assert!(alice_list["items"][0]["ref_json"].is_object());

    let always_denied = client
        .post(format!("{}/api/inbox/{item_id}/resolve", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "action": "approve_always" }))
        .send()
        .await
        .unwrap();
    assert_eq!(always_denied.status(), StatusCode::FORBIDDEN);

    // 4. Alice resolves with approve_once -> moves to done and updates card status.
    let ok_resolve = client
        .post(format!("{}/api/inbox/{item_id}/resolve", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "action": "approve_once" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resolve.status(), StatusCode::OK);
    let res_json: Value = ok_resolve.json().await.unwrap();
    assert_eq!(res_json["card_status"], json!("resolved"));
    assert_eq!(res_json["item"]["tab"], json!("done"));
    assert_eq!(
        srv.store
            .get_card(&strict_card.card_id)
            .unwrap()
            .unwrap()
            .status,
        "resolved"
    );
}

#[tokio::test]
async fn m07_atomic_memory_clear_and_bulk_undo_for_coworker_and_about_me() {
    let srv = spawn_cw05_server("m07_clear").await;
    let client = reqwest::Client::new();

    let tok_alice = "tok_alice_m07";
    let tok_bob = "tok_bob_m07";
    srv.users
        .add_user(
            &NewUser::new(
                "usr_alice_m07",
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
                "usr_bob_m07",
                "Bob",
                vec!["ops".to_owned()],
                vec!["internal".to_owned()],
                tok_bob,
            )
            .unwrap(),
        )
        .unwrap();

    // 1. Add 3 coworker memories for analyst + 1 for lead (Alice), plus 1 for Bob.
    for (i, (bot, inc)) in [
        ("analyst", "always"),
        ("analyst", "relevant"),
        ("analyst", "relevant"),
        ("lead", "always"),
    ]
    .iter()
    .enumerate()
    {
        let r = client
            .post(format!("{}/api/memory", srv.base))
            .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
            .json(&json!({
                "target": "coworker",
                "bot_id": bot,
                "kind": "preference",
                "key": format!("k_{i}"),
                "value": format!("val_{i}"),
                "inclusion": inc,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
    }
    let bob_post = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .json(&json!({
            "target": "coworker",
            "bot_id": "analyst",
            "kind": "fact",
            "key": "bob_k",
            "value": "bob secret",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_post.status(), StatusCode::CREATED);

    // Clear analyst memories for Alice -> 200 { cleared: 3, journal_id }
    let clear_cw = client
        .post(format!("{}/api/memory/clear", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "target": "coworker", "bot_id": "analyst" }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_cw.status(), StatusCode::OK);
    let clear_cw_body: Value = clear_cw.json().await.unwrap();
    assert_eq!(clear_cw_body["cleared"], json!(3));
    let cw_jid = clear_cw_body["journal_id"].as_str().unwrap().to_owned();
    assert!(!cw_jid.is_empty());

    // Analyst is now empty for Alice, while Lead (1) and Bob's Analyst (1) remain intact.
    let alice_analyst: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        alice_analyst["coworker_memory"]["always"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        alice_analyst["coworker_memory"]["relevant"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let alice_lead: Value = client
        .get(format!("{}/api/memory?bot_id=lead", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        alice_lead["coworker_memory"]["always"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let bob_analyst: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        bob_analyst["coworker_memory"]["relevant"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Bob cannot undo Alice's clear journal.
    let bob_undo = client
        .post(format!("{}/api/memory/undo/{cw_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_bob}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_undo.status(), StatusCode::NOT_FOUND);

    // Alice undoes clear -> all 3 analyst memories restored cleanly.
    let undo_cw = client
        .post(format!("{}/api/memory/undo/{cw_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(undo_cw.status(), StatusCode::OK);
    let restored_analyst: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        restored_analyst["coworker_memory"]["always"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        restored_analyst["coworker_memory"]["relevant"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 2. Add 3 about_me entries for Alice -> clear -> empty -> bulk undo restores all 3.
    for i in 0..3 {
        let r = client
            .post(format!("{}/api/memory", srv.base))
            .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
            .json(&json!({
                "target": "about_me",
                "kind": "preference",
                "key": format!("bio_{i}"),
                "value": format!("Bio item {i}"),
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
    }
    let clear_me = client
        .post(format!("{}/api/memory/clear", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "target": "about_me" }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_me.status(), StatusCode::OK);
    let clear_me_body: Value = clear_me.json().await.unwrap();
    assert_eq!(clear_me_body["cleared"], json!(3));
    let me_jid = clear_me_body["journal_id"].as_str().unwrap().to_owned();
    assert!(!me_jid.is_empty());

    let after_clear_me: Value = client
        .get(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_clear_me["about_me"].as_array().unwrap().len(), 0);

    // Clearing empty about_me returns cleared: 0, journal_id: "".
    let clear_empty = client
        .post(format!("{}/api/memory/clear", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "target": "about_me" }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_empty.status(), StatusCode::OK);
    let empty_body: Value = clear_empty.json().await.unwrap();
    assert_eq!(empty_body["cleared"], json!(0));
    assert_eq!(empty_body["journal_id"], json!(""));

    // Undo about_me clear restores all 3 entries.
    let undo_me = client
        .post(format!("{}/api/memory/undo/{me_jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap();
    assert_eq!(undo_me.status(), StatusCode::OK);
    let restored_me: Value = client
        .get(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored_me["about_me"].as_array().unwrap().len(), 3);

    // Invalid target returns 400 Bad Request.
    let bad_target = client
        .post(format!("{}/api/memory/clear", srv.base))
        .header(AUTHORIZATION, format!("Bearer {tok_alice}"))
        .json(&json!({ "target": "bogus" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_target.status(), StatusCode::BAD_REQUEST);
}
