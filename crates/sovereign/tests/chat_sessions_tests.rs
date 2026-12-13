#[allow(dead_code)]
#[path = "../../sovereign-agent/tests/common/scripted_llm.rs"]
mod scripted_llm;

use futures_util::future::join_all;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::{build_app_services, workstation_user_id};
use sovereign_agent::ring::{DraftRow, DraftStatus, RingStore};
use sovereign_agent::AgentLlm;
use sovereign_kb::vault::{NewUser, UserStore};
use sovereign_llm::{CompletionOptions, CompletionResponse, TokenUsage};
use sovereign_types::{ChatMessage, ModelRole, Result as SovResult};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct ScriptedChatLlm {
    replies: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedChatLlm {
    fn new(replies: Vec<CompletionResponse>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
        }
    }

    fn say(text: &str) -> CompletionResponse {
        CompletionResponse {
            content: text.to_owned(),
            tool_calls: Vec::new(),
            model: "fake-chat-p2".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        }
    }
}

#[async_trait::async_trait]
impl AgentLlm for ScriptedChatLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        let resp = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| CompletionResponse {
            content: "Done.".into(),
            tool_calls: Vec::new(),
            model: "fake-chat-p2".into(),
            finish_reason: Some("stop".into()),
            usage: Some(TokenUsage::default()),
        });
        if !resp.content.is_empty() {
            let _ = tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

struct ChatServer {
    base: String,
    token: String,
    users: Arc<UserStore>,
    store: Arc<RingStore>,
    root: PathBuf,
    downloads: PathBuf,
    desktop: PathBuf,
    _key_cleanup: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for ChatServer {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn copy_recipes_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            fs::copy(&path, dst.join(path.file_name().unwrap())).unwrap();
        }
    }
}

async fn spawn_chat_server_at(root: PathBuf, llm: Arc<dyn AgentLlm>) -> ChatServer {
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
    let shipped_recipes = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
    copy_recipes_dir(&shipped_recipes, &recipes_dir);
    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Coordinator\"\ndescription = \"Front desk\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Answer safely.\"\n",
    )
    .unwrap();
    fs::write(workspace.join("notes.md"), "turbine test note").unwrap();

    let cfg_path = root.join("sovereign.toml");
    if !cfg_path.is_file() {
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
    }

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let key_cleanup = audit.key_path().to_path_buf();
    let _ = audit.append(json!({ "kind": "test_boot" }));

    let services = build_app_services(&cfg, audit, Some(llm)).unwrap();
    if let Some(ref ring) = services.ring {
        ring.startup().await.unwrap();
    }
    let users = Arc::clone(&services.users);
    let store = services
        .ring
        .as_ref()
        .expect("ring must be enabled in test config")
        .store
        .clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    ChatServer {
        base: format!("http://{addr}"),
        token,
        users,
        store,
        root,
        downloads,
        desktop,
        _key_cleanup: key_cleanup,
        handle,
    }
}

async fn spawn_chat_server(label: &str, llm: Arc<dyn AgentLlm>) -> ChatServer {
    let root =
        std::env::temp_dir().join(format!("maos_chat_p2_{label}_{}", Uuid::new_v4().simple()));
    spawn_chat_server_at(root, llm).await
}

fn llm_say(text: &str) -> Arc<dyn AgentLlm> {
    Arc::new(ScriptedChatLlm::new(vec![ScriptedChatLlm::say(text)]))
}

async fn post_chat(
    client: &reqwest::Client,
    srv: &ChatServer,
    token: &str,
    body: Value,
) -> reqwest::Response {
    client
        .post(format!("{}/api/chat", srv.base))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn drain_sse_body(resp: reqwest::Response) -> (reqwest::header::HeaderMap, String) {
    let headers = resp.headers().clone();
    let bytes = resp.bytes().await.unwrap();
    (headers, String::from_utf8_lossy(&bytes).into_owned())
}

fn add_user(users: &UserStore, id: &str, name: &str, token: &str) {
    users
        .add_user(
            &NewUser::new(id, name, Vec::new(), vec!["internal".into()], token).unwrap(),
        )
        .unwrap();
}

#[tokio::test]
async fn chat_sessions_persist_list_search_and_detail() {
    let srv = spawn_chat_server("persist", llm_say("Hello there, all good.")).await;
    let client = reqwest::Client::new();

    // Unauthenticated sessions listing is 401.
    let unauth = client
        .get(format!("{}/api/chat/sessions", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // First turn without a session id creates a server-side session.
    let resp = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({
            "message": "Summarize quarterly turbine output for me",
            "attachments": ["notes.md"],
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (headers, body) = drain_sse_body(resp).await;
    assert!(body.contains("event: done"), "expected done frame: {body}");
    let sid = headers
        .get("x-chat-session-id")
        .expect("session id header")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!sid.is_empty());

    // Second turn on the same session persists too.
    let resp2 = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({ "message": "And now the follow-up", "session_id": sid }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let (_, body2) = drain_sse_body(resp2).await;
    assert!(body2.contains("event: done"), "expected done frame: {body2}");

    // Listing shows one session with derived title and two user turns.
    let list: Value = client
        .get(format!("{}/api/chat/sessions", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["persisted"], true);
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], sid);
    assert!(sessions[0]["title"]
        .as_str()
        .unwrap()
        .contains("Summarize quarterly"));
    assert_eq!(sessions[0]["message_count"], 4);
    assert_eq!(sessions[0]["pinned"], false);
    assert_eq!(sessions[0]["archived"], false);

    // Detail carries user text, attachments, and the bot answer.
    let detail: Value = client
        .get(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let messages = detail["session"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0]["sender"], "user");
    assert_eq!(
        messages[0]["text"],
        "Summarize quarterly turbine output for me"
    );
    assert_eq!(messages[0]["attachments"], json!(["notes.md"]));
    assert_eq!(messages[1]["sender"], "bot");
    assert!(messages[1]["text"].as_str().unwrap().contains("Hello there"));

    // Search matches title, message text, and attachment names.
    for q in ["turbine", "follow-up", "notes.md", "HELLO THERE"] {
        let found: Value = client
            .get(format!("{}/api/chat/sessions?q={q}", srv.base))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(found["sessions"].as_array().unwrap().len(), 1, "q={q}");
    }
    let missing: Value = client
        .get(format!("{}/api/chat/sessions?q=zzz-no-such-text", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missing["sessions"].as_array().unwrap().len(), 0);

    // Unknown session id is 404.
    let nf = client
        .get(format!("{}/api/chat/sessions/cs_does_not_exist", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(nf.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn chat_temporary_turns_do_not_persist() {
    let srv = spawn_chat_server("temporary", llm_say("Temp answer.")).await;
    let client = reqwest::Client::new();

    let resp = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({ "message": "Ephemeral question", "temporary": true, "session_id": "cs-temp-01" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, body) = drain_sse_body(resp).await;
    assert!(body.contains("event: done"));

    let list: Value = client
        .get(format!("{}/api/chat/sessions", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 0);

    let nf = client
        .get(format!("{}/api/chat/sessions/cs-temp-01", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(nf.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn chat_sessions_enforce_caller_isolation() {
    let srv = spawn_chat_server("isolation", llm_say("Alice answer.")).await;
    let client = reqwest::Client::new();
    add_user(&srv.users, "usr_alice", "Alice", "alice-tok-01");
    add_user(&srv.users, "usr_bob", "Bob", "bob-tok-01");

    let resp = post_chat(
        &client,
        &srv,
        "alice-tok-01",
        json!({ "message": "Alice private question" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (headers, _) = drain_sse_body(resp).await;
    let sid = headers
        .get("x-chat-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // Bob cannot read, rename, or delete Alice's session (404 not found, no ownership leak);
    // his list is empty.
    for (method, url, body) in [
        ("get", format!("{}/api/chat/sessions/{sid}", srv.base), None),
        (
            "patch",
            format!("{}/api/chat/sessions/{sid}", srv.base),
            Some(json!({ "title": "Hijacked" })),
        ),
        (
            "delete",
            format!("{}/api/chat/sessions/{sid}", srv.base),
            None,
        ),
    ] {
        let req = match method {
            "get" => client.get(&url),
            "patch" => client.patch(&url).json(&body.unwrap()),
            _ => client.delete(&url),
        };
        let r = req
            .header(AUTHORIZATION, "Bearer bob-tok-01")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{method} {url}");
        let err_body = r.text().await.unwrap();
        assert!(
            !err_body.contains("belongs to another user"),
            "must not disclose ownership: {err_body}"
        );
    }
    let bob_list: Value = client
        .get(format!("{}/api/chat/sessions", srv.base))
        .header(AUTHORIZATION, "Bearer bob-tok-01")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_list["sessions"].as_array().unwrap().len(), 0);

    // Workstation admin (daemon token) can still read it.
    let admin: Value = client
        .get(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(admin["session"]["id"], sid);
    assert_eq!(admin["session"]["owner_user_id"], "usr_alice");
}

#[tokio::test]
async fn chat_sessions_rename_pin_archive_truncate_delete() {
    let srv = spawn_chat_server("crud", llm_say("Crud answer.")).await;
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", srv.token);

    let resp = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({ "message": "Crud timeline one two three" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (headers, _) = drain_sse_body(resp).await;
    let sid = headers
        .get("x-chat-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // Rename + pin.
    let patched: Value = client
        .patch(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "title": "Renamed session", "pinned": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["session"]["title"], "Renamed session");
    assert_eq!(patched["session"]["pinned"], true);

    // Invalid titles are 400 and leave state unchanged.
    for bad in [json!({ "title": "   " }), json!({ "title": "x".repeat(121) })] {
        let r = client
            .patch(format!("{}/api/chat/sessions/{sid}", srv.base))
            .header(AUTHORIZATION, auth.clone())
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    // Archive hides it from the default list but not from ?archived=all.
    let archived: Value = client
        .patch(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "archived": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(archived["session"]["archived"], true);
    let hidden: Value = client
        .get(format!("{}/api/chat/sessions", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hidden["sessions"].as_array().unwrap().len(), 0);
    let shown: Value = client
        .get(format!("{}/api/chat/sessions?archived=all", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(shown["sessions"].as_array().unwrap().len(), 1);
    let only_archived: Value = client
        .get(format!("{}/api/chat/sessions?archived=true", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(only_archived["sessions"].as_array().unwrap().len(), 1);
    // Unarchive for the truncate/delete steps below.
    client
        .patch(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "archived": false }))
        .send()
        .await
        .unwrap();

    // Truncate keeps the most recent message only.
    let truncated: Value = client
        .patch(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "truncate_to_count": 1 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let msgs = truncated["session"]["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["sender"], "bot");

    // Delete removes it; second delete is 404.
    let del: Value = client
        .delete(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del, json!({ "deleted": true, "id": sid }));
    let gone = client
        .get(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    let gone2 = client
        .delete(format!("{}/api/chat/sessions/{sid}", srv.base))
        .header(AUTHORIZATION, auth)
        .send()
        .await
        .unwrap();
    assert_eq!(gone2.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn chat_sessions_survive_daemon_restart_via_disk() {
    let root =
        std::env::temp_dir().join(format!("maos_chat_p2_reload_{}", Uuid::new_v4().simple()));
    let srv = spawn_chat_server_at(root.clone(), llm_say("Durable answer.")).await;
    let client = reqwest::Client::new();

    let resp = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({ "message": "Remember this across restarts" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (headers, _) = drain_sse_body(resp).await;
    let sid = headers
        .get("x-chat-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(Path::new(&srv.root).join("data").join("chat_sessions.json").is_file());

    // Shut the first server down (releasing the audit ledger lock), then
    // bring a fresh server up on the same data dir: it must reload sessions.
    srv.handle.abort();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let srv2 = spawn_chat_server_at(root, llm_say("Fresh.")).await;
    let detail: Value = client
        .get(format!("{}/api/chat/sessions/{sid}", srv2.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv2.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["session"]["id"], sid);
    assert!(detail["session"]["title"]
        .as_str()
        .unwrap()
        .contains("Remember this"));
    assert_eq!(detail["session"]["messages"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn ring_threads_pin_archive_search_patch_delete() {
    let srv = spawn_chat_server("threads", llm_say("Unused.")).await;
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", srv.token);
    let ws_user = workstation_user_id();

    // Seed threads directly through the store.
    let (tid_a, _) = srv
        .store
        .create_or_resolve_thread(&ws_user, None, "Quarterly turbine review")
        .unwrap();
    let (tid_b, _) = srv
        .store
        .create_or_resolve_thread(&ws_user, None, "Vacation packing list")
        .unwrap();

    // Baseline list contains both with new flags defaulting false.
    let base: Value = client
        .get(format!("{}/api/ring/threads", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(base["threads"].as_array().unwrap().len(), 2);
    assert!(base["threads"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["pinned"] == false && t["archived"] == false));

    // Unauthenticated thread access is 401.
    let unauth = client
        .get(format!("{}/api/ring/threads", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Rename + pin thread A.
    let patched: Value = client
        .patch(format!("{}/api/ring/threads/{tid_a}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "title": "Turbine review Q4", "pinned": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["thread"]["title"], "Turbine review Q4");
    assert_eq!(patched["thread"]["pinned"], true);

    // Invalid title is 400.
    let bad = client
        .patch(format!("{}/api/ring/threads/{tid_a}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "title": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Pinned sorts first.
    let ordered: Value = client
        .get(format!("{}/api/ring/threads", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = ordered["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["thread_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids[0], tid_a);

    // Search matches titles case-insensitively.
    let found: Value = client
        .get(format!("{}/api/ring/threads?q=turbine", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found["threads"].as_array().unwrap().len(), 1);
    assert_eq!(found["threads"][0]["thread_id"], tid_a);
    let none: Value = client
        .get(format!("{}/api/ring/threads?q=zzz-no-such-thread", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(none["threads"].as_array().unwrap().len(), 0);

    // Archive hides from the default list but not from archived=all.
    client
        .patch(format!("{}/api/ring/threads/{tid_b}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    let hidden: Value = client
        .get(format!("{}/api/ring/threads", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hidden["threads"].as_array().unwrap().len(), 1);
    let shown: Value = client
        .get(format!("{}/api/ring/threads?archived=all", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(shown["threads"].as_array().unwrap().len(), 2);

    // Cross-user access returns generic 404 (no existence/ownership disclosure); missing thread is 404.
    add_user(&srv.users, "usr_bob", "Bob", "bob-thread-tok");
    let foreign_get = client
        .get(format!("{}/api/ring/threads/{tid_a}", srv.base))
        .header(AUTHORIZATION, "Bearer bob-thread-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_get.status(), StatusCode::NOT_FOUND);
    let foreign_get_body = foreign_get.text().await.unwrap();
    assert!(
        !foreign_get_body.contains("belongs to another user"),
        "must not disclose ownership: {foreign_get_body}"
    );
    let foreign_patch = client
        .patch(format!("{}/api/ring/threads/{tid_a}", srv.base))
        .header(AUTHORIZATION, "Bearer bob-thread-tok")
        .json(&json!({ "title": "Hijacked" }))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_patch.status(), StatusCode::NOT_FOUND);
    let foreign_delete = client
        .delete(format!("{}/api/ring/threads/{tid_a}", srv.base))
        .header(AUTHORIZATION, "Bearer bob-thread-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_delete.status(), StatusCode::NOT_FOUND);
    let foreign_delete_body = foreign_delete.text().await.unwrap();
    assert!(
        !foreign_delete_body.contains("belongs to another user"),
        "must not disclose ownership: {foreign_delete_body}"
    );
    let foreign_files = client
        .get(format!("{}/api/ring/threads/{tid_a}/files", srv.base))
        .header(AUTHORIZATION, "Bearer bob-thread-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_files.status(), StatusCode::NOT_FOUND);
    let foreign_close = client
        .post(format!("{}/api/ring/threads/{tid_a}/close", srv.base))
        .header(AUTHORIZATION, "Bearer bob-thread-tok")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_close.status(), StatusCode::NOT_FOUND);
    let missing = client
        .get(format!("{}/api/ring/threads/th_missing", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Delete removes the thread; detail is 404 afterwards; repeat delete 404s.
    let del: Value = client
        .delete(format!("{}/api/ring/threads/{tid_b}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del, json!({ "deleted": true, "id": tid_b }));
    let gone = client
        .get(format!("{}/api/ring/threads/{tid_b}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    let gone2 = client
        .delete(format!("{}/api/ring/threads/{tid_b}", srv.base))
        .header(AUTHORIZATION, auth)
        .send()
        .await
        .unwrap();
    assert_eq!(gone2.status(), StatusCode::NOT_FOUND);
}

fn file_organize_llm(files: &[&str]) -> Arc<dyn AgentLlm> {
    Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Invoices", "files": files }] }).to_string(),
    ]))
}

async fn wait_for_run_status(
    client: &reqwest::Client,
    srv: &ChatServer,
    run_id: &str,
    want: &[&str],
) -> Value {
    let mut last = Value::Null;
    for _ in 0..200 {
        let resp = client
            .get(format!("{}/api/ring/runs/{run_id}", srv.base))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.unwrap();
        let st = body["run"]["status"].as_str().unwrap_or("");
        if want.contains(&st) {
            return body;
        }
        if matches!(st, "completed" | "partial" | "failed" | "cancelled") {
            panic!("run {run_id} reached terminal status {st} while waiting for {want:?}: {body}");
        }
        last = body;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for run {run_id} status in {want:?}; last={last}");
}

async fn start_file_organize(client: &reqwest::Client, srv: &ChatServer) -> Value {
    let resp = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Organize my Downloads into project folders on the Desktop",
            "auto_approve": "none",
            "client": "api"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.json::<Value>().await.unwrap()
}

#[tokio::test]
async fn ring_thread_delete_refuses_active_run_and_allows_completion() {
    let srv = spawn_chat_server("active_del", file_organize_llm(&["f1"])).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf-content").unwrap();
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", srv.token);

    let created = start_file_organize(&client, &srv).await;
    let run_id = created["run_id"].as_str().unwrap().to_owned();
    let thread_id = created["thread_id"].as_str().unwrap().to_owned();

    let waiting = wait_for_run_status(&client, &srv, &run_id, &["waiting_approval"]).await;
    let apr_id = waiting["pending_approval"]["id"]
        .as_str()
        .expect("pending approval id")
        .to_owned();

    // Deleting while run is active / waiting_approval must return 409 Conflict.
    let del_resp = client
        .delete(format!("{}/api/ring/threads/{thread_id}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::CONFLICT);
    let del_err: Value = del_resp.json().await.unwrap();
    let err_msg = del_err["error"].as_str().unwrap_or("");
    assert!(
        err_msg.contains("thread has an active run; stop it first"),
        "expected active-run refusal message, got: {del_err}"
    );

    // Approving the pending step still completes the run cleanly.
    let dec = client
        .post(format!("{}/api/approvals/{apr_id}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(dec.status(), StatusCode::OK);
    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;
    assert!(srv
        .desktop
        .join("Projects")
        .join("Invoices")
        .join("inv.pdf")
        .is_file());

    // Once completed, deleting the thread succeeds.
    let del_ok = client
        .delete(format!("{}/api/ring/threads/{thread_id}", srv.base))
        .header(AUTHORIZATION, auth)
        .send()
        .await
        .unwrap();
    assert_eq!(del_ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn ring_thread_delete_preserves_undo_history_and_drafts() {
    let srv = spawn_chat_server("undo_draft_keep", file_organize_llm(&["f1"])).await;
    fs::write(srv.downloads.join("keep.pdf"), b"important-bytes").unwrap();
    let client = reqwest::Client::new();
    let auth = format!("Bearer {}", srv.token);
    let ws_user = workstation_user_id();

    let created = start_file_organize(&client, &srv).await;
    let run_id = created["run_id"].as_str().unwrap().to_owned();
    let thread_id = created["thread_id"].as_str().unwrap().to_owned();

    let waiting = wait_for_run_status(&client, &srv, &run_id, &["waiting_approval"]).await;
    let apr_id = waiting["pending_approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dec = client
        .post(format!("{}/api/approvals/{apr_id}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(dec.status(), StatusCode::OK);
    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;
    assert!(!srv.downloads.join("keep.pdf").exists());
    assert!(srv
        .desktop
        .join("Projects")
        .join("Invoices")
        .join("keep.pdf")
        .is_file());

    // Attach an unsent email draft to the thread's run.
    let draft_id = "dr_keep_after_delete";
    srv.store
        .insert_draft(&DraftRow {
            draft_id: draft_id.to_owned(),
            run_id: run_id.clone(),
            user_id: ws_user.clone(),
            to: vec!["alice@example.com".to_owned()],
            cc: Vec::new(),
            subject: "Quarterly summary".to_owned(),
            body: "Unsent draft body".to_owned(),
            attachments: Vec::new(),
            in_reply_to: None,
            status: DraftStatus::Draft,
            created_at: "2026-12-13T12:00:00Z".to_owned(),
            send_after: None,
            sent_at: None,
            message_id: None,
        })
        .unwrap();

    // Delete the thread.
    let del = client
        .delete(format!("{}/api/ring/threads/{thread_id}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    let gone = client
        .get(format!("{}/api/ring/threads/{thread_id}", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    // Undo journal must still be listed and executable.
    let undo_list: Value = client
        .get(format!("{}/api/ring/undo", srv.base))
        .header(AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let journals = undo_list["journals"].as_array().unwrap();
    assert_eq!(journals.len(), 1, "undo journal was lost: {undo_list}");
    let journal_id = journals[0]["journal_id"].as_str().unwrap();

    let undo_resp = client
        .post(format!("{}/api/ring/undo/{journal_id}", srv.base))
        .header(AUTHORIZATION, auth)
        .send()
        .await
        .unwrap();
    assert_eq!(undo_resp.status(), StatusCode::OK);
    let undo_body: Value = undo_resp.json().await.unwrap();
    assert_eq!(undo_body["ok"], json!(true));
    assert!(srv.downloads.join("keep.pdf").is_file());

    // Unsent email draft must still exist and remain queryable.
    let saved_draft = srv
        .store
        .get_draft(draft_id)
        .unwrap()
        .expect("unsent draft must survive thread deletion");
    assert_eq!(saved_draft.status, DraftStatus::Draft);
    assert_eq!(saved_draft.subject, "Quarterly summary");
}

#[tokio::test]
async fn chat_sessions_concurrent_writes_persist_all_messages() {
    let srv = spawn_chat_server("concurrent20", Arc::new(ScriptedChatLlm::new(Vec::new()))).await;
    let client = reqwest::Client::new();
    let sid = "cs_concurrent_20";

    let futs = (0..20).map(|i| {
        let client = client.clone();
        let base = srv.base.clone();
        let token = srv.token.clone();
        async move {
            let resp = client
                .post(format!("{base}/api/chat"))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .json(&json!({
                    "message": format!("concurrent message {i:02}"),
                    "session_id": sid,
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let (_, body) = drain_sse_body(resp).await;
            assert!(body.contains("event: done"), "turn {i} missing done: {body}");
        }
    });
    join_all(futs).await;

    let persist_path = srv.root.join("data").join("chat_sessions.json");
    let raw = fs::read_to_string(&persist_path).unwrap();
    let parsed: Value = serde_json::from_str(&raw).expect("chat_sessions.json must be valid JSON");
    let messages = parsed["sessions"][sid]["detail"]["messages"]
        .as_array()
        .expect("persisted session messages");
    let user_msgs: Vec<&str> = messages
        .iter()
        .filter(|m| m["sender"] == "user")
        .filter_map(|m| m["text"].as_str())
        .collect();
    assert_eq!(user_msgs.len(), 20, "expected all 20 user messages persisted");
    assert_eq!(messages.len(), 40, "expected 20 user + 20 bot messages");
}

#[tokio::test]
async fn chat_sessions_corrupt_file_is_quarantined_and_never_overwritten() {
    let root = std::env::temp_dir().join(format!("maos_chat_corrupt_{}", Uuid::new_v4().simple()));
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let persist_path = data_dir.join("chat_sessions.json");
    let corrupt_payload = "{corrupt_json_sentinel: [unclosed";
    fs::write(&persist_path, corrupt_payload).unwrap();

    let srv = spawn_chat_server_at(root.clone(), llm_say("Fresh after quarantine.")).await;
    let client = reqwest::Client::new();

    // Corrupt file must be renamed to *.corrupt-* backup before new writes.
    let find_corrupt_backup = || -> Option<PathBuf> {
        fs::read_dir(&data_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("sessions.json.corrupt-"))
            })
    };
    let backup = find_corrupt_backup().expect("corrupt backup file must exist");
    assert_eq!(fs::read_to_string(&backup).unwrap(), corrupt_payload);

    // Sending a new message writes fresh valid JSON without deleting the backup.
    let resp = post_chat(
        &client,
        &srv,
        &srv.token,
        json!({ "message": "New session after corrupt load" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, body) = drain_sse_body(resp).await;
    assert!(body.contains("event: done"));

    let fresh: Value =
        serde_json::from_str(&fs::read_to_string(&persist_path).unwrap()).unwrap();
    assert_eq!(fresh["sessions"].as_object().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(&backup).unwrap(), corrupt_payload);
}

#[tokio::test]
async fn ring_thread_patch_updates_atomically_and_rejects_invalid_title() {
    let srv = spawn_chat_server("patch_tx", llm_say("Unused.")).await;
    let ws_user = workstation_user_id();
    let (tid, _) = srv
        .store
        .create_or_resolve_thread(&ws_user, None, "Original Title")
        .unwrap();

    // Invalid title must reject without mutating pinned or archived.
    let err = srv
        .store
        .patch_thread(&ws_user, &tid, Some("   "), Some(true), Some(true))
        .unwrap_err();
    assert_eq!(err.code, "invalid_input");
    let detail = srv.store.get_thread_detail(&ws_user, &tid).unwrap().unwrap();
    assert_eq!(detail.thread.title, "Original Title");
    assert!(!detail.thread.pinned);
    assert!(!detail.thread.archived);

    // Valid multi-field patch updates all three fields together.
    let updated = srv
        .store
        .patch_thread(&ws_user, &tid, Some("Updated Title"), Some(true), Some(true))
        .unwrap()
        .unwrap();
    assert_eq!(updated.title, "Updated Title");
    assert!(updated.pinned);
    assert!(updated.archived);
}
