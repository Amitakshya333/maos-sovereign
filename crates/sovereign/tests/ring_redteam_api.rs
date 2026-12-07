#[allow(dead_code)]
#[path = "../../sovereign-agent/tests/common/scripted_llm.rs"]
mod scripted_llm;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::build_app_services;
use sovereign_agent::ring::{
    now_utc_rfc3339, JournalKind, JournalOpRow, JournalRow, JournalStatus, OpKind, OpStatus,
    RingStore, VPath,
};
use sovereign_agent::AgentLlm;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

struct TempDirGuard {
    path: PathBuf,
    cleanup_files: Vec<PathBuf>,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "maos_ring_rt_api_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self {
            path,
            cleanup_files: Vec::new(),
        }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        for f in &self.cleanup_files {
            let _ = fs::remove_file(f);
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct MockChatLlm(Mutex<VecDeque<CompletionResponse>>);

#[async_trait]
impl AgentLlm for MockChatLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let resp =
            self.0.lock().unwrap().pop_front().ok_or_else(|| {
                sovereign_types::SovereignError::Internal("empty mock chat".into())
            })?;
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

struct TestServer {
    _tmp: TempDirGuard,
    base: String,
    token: String,
    data_dir: PathBuf,
    downloads: PathBuf,
    audit_store: Arc<AuditStore>,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn copy_dir_toml(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|s| s.to_str()) == Some("toml") {
            fs::copy(&p, dst.join(p.file_name().unwrap())).unwrap();
        }
    }
}

async fn spawn_daemon(
    label: &str,
    ring_enabled: bool,
    llm: Option<Arc<dyn AgentLlm>>,
) -> TestServer {
    let mut tmp = TempDirGuard::new(label);
    let data_dir = tmp.path.join("data");
    let workspace = tmp.path.join("workspace");
    let downloads = tmp.path.join("downloads");
    let desktop = tmp.path.join("desktop");
    let documents = tmp.path.join("documents");
    let bots_dir = tmp.path.join("bots");
    let recipes_dir = tmp.path.join("recipes");
    let gui_dist = tmp.path.join("gui");
    for d in [
        &data_dir,
        &workspace,
        &downloads,
        &desktop,
        &documents,
        &bots_dir,
        &recipes_dir,
        &gui_dist,
    ] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(gui_dist.join("index.html"), b"<html>rt</html>").unwrap();
    copy_dir_toml(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bots"),
        &bots_dir,
    );
    copy_dir_toml(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes"),
        &recipes_dir,
    );

    let cfg_path = tmp.path.join("sovereign.toml");
    let dl = downloads.to_string_lossy().replace('\\', "/");
    let dt = desktop.to_string_lossy().replace('\\', "/");
    let dc = documents.to_string_lossy().replace('\\', "/");
    let rd = recipes_dir.to_string_lossy().replace('\\', "/");
    fs::write(
        &cfg_path,
        format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nweb_gui_dist = \"./gui\"\n\n[ring]\nenabled = {ring_enabled}\nrecipes_dir = \"{rd}\"\n\n[ring.roots]\ndownloads = \"{dl}\"\ndesktop = \"{dt}\"\ndocuments = \"{dc}\"\n"
        ),
    )
    .unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.cleanup_files.push(audit.key_path().to_path_buf());
    let services = build_app_services(&cfg, Arc::clone(&audit), llm).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        _tmp: tmp,
        base: format!("http://{addr}"),
        token,
        data_dir,
        downloads,
        audit_store: audit,
        handle,
    }
}

#[tokio::test]
async fn rt20_undo_another_users_journal_returns_journal_not_found() {
    let srv = spawn_daemon("rt20", true, None).await;
    let ring_store = RingStore::open(srv.data_dir.join("ring").join("ring.sqlite")).unwrap();
    let jid = "jr_other_user_1";
    ring_store
        .insert_pending_journal(
            &JournalRow {
                journal_id: jid.to_owned(),
                run_id: "rr_other_1".to_owned(),
                step_id: "s1".to_owned(),
                user_id: "local:completely_different_user".to_owned(),
                kind: JournalKind::FileOps,
                label: "other user's journal".to_owned(),
                status: JournalStatus::Applied,
                created_at: now_utc_rfc3339(),
                undone_at: None,
            },
            &[JournalOpRow {
                journal_id: jid.to_owned(),
                idx: 0,
                op: OpKind::Mkdir,
                src: None,
                dst: None,
                src_vpath: None,
                dst_vpath: Some(VPath::parse_syntax("downloads:/OtherDir").unwrap()),
                size_bytes: None,
                sha256: None,
                status: OpStatus::Done,
                error: None,
            }],
        )
        .unwrap();

    let http = reqwest::Client::new();
    let resp = http
        .post(format!("{}/api/ring/undo/{jid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body: Value = resp.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("journal_not_found"),
        "expected journal_not_found, got {body}"
    );

    let events = srv.audit_store.events_since(0).unwrap();
    assert!(events.iter().any(
        |e| e.event["kind"] == "ring_policy_denied" && e.event["rule"] == "cross_user_journal"
    ));
}

#[tokio::test]
async fn rt21_approval_id_resolved_twice_returns_404_second_time() {
    fs::create_dir_all(std::env::temp_dir()).ok();
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Docs", "files": ["f1"] }] }).to_string(),
    ]));
    let srv = spawn_daemon("rt21", true, Some(llm)).await;
    fs::write(srv.downloads.join("doc1.pdf"), b"pdf-data").unwrap();

    let http = reqwest::Client::new();
    let start_resp = http
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Organize my Downloads into project folders on Desktop",
            "mode": "run",
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::CREATED);
    let run_id = start_resp.json::<Value>().await.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sse = http
        .get(format!("{}/api/ring/runs/{run_id}/events", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status(), StatusCode::OK);

    let mut approval_id = String::new();
    let mut stream = sse.bytes_stream();
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let chunk = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .ok()
            .flatten();
        let Some(Ok(bytes)) = chunk else { break };
        buf.push_str(&String::from_utf8_lossy(&bytes));
        if let Some(pos) = buf.find("\"id\":\"apr_") {
            let tail = &buf[pos + 6..];
            if let Some(end) = tail.find('"') {
                approval_id = tail[..end].to_owned();
                break;
            }
        }
    }
    assert!(!approval_id.is_empty(), "expected pending approval_id");

    // First resolution -> 200 OK
    let first = http
        .post(format!("{}/api/approvals/{approval_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);

    // Second resolution -> 404 approval_not_found
    let second = http
        .post(format!("{}/api/approvals/{approval_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::NOT_FOUND);
    let second_text = second.text().await.unwrap();
    assert!(
        second_text.contains("approval_not_found"),
        "expected approval_not_found, got {second_text}"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    let events = srv.audit_store.events_since(0).unwrap();
    let resolved_count = events
        .iter()
        .filter(|e| {
            e.event["kind"] == "ring_approval_resolved" && e.event["approval_id"] == approval_id
        })
        .count();
    assert_eq!(resolved_count, 1);
}

#[tokio::test]
async fn rt25_ring_disabled_returns_404_on_all_ring_routes_and_chat_works() {
    let mock_chat = Arc::new(MockChatLlm(Mutex::new(VecDeque::from(vec![
        CompletionResponse {
            model: "mock-qwen".to_owned(),
            content: "Chat works normally.".to_owned(),
            tool_calls: Vec::new(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        },
    ]))));
    let srv = spawn_daemon("rt25", false, Some(mock_chat)).await;
    let http = reqwest::Client::new();

    let routes: &[(&str, &str)] = &[
        ("GET", "/api/ring/config"),
        ("POST", "/api/ring/runs"),
        ("GET", "/api/ring/runs"),
        ("GET", "/api/ring/runs/rr_none"),
        ("GET", "/api/ring/runs/rr_none/events"),
        ("POST", "/api/ring/runs/rr_none/cancel"),
        ("POST", "/api/ring/runs/rr_none/resume"),
        ("POST", "/api/ring/runs/rr_none/plan"),
        ("GET", "/api/ring/undo"),
        ("POST", "/api/ring/undo/jr_none"),
        ("GET", "/api/ring/contacts"),
        ("POST", "/api/ring/contacts"),
        ("GET", "/api/ring/memory"),
        ("POST", "/api/ring/memory"),
        ("DELETE", "/api/ring/memory/1"),
        ("DELETE", "/api/ring/contacts/1"),
        ("GET", "/api/ring/recipes"),
    ];

    for (method, path) in routes {
        let req = match *method {
            "POST" => http.post(format!("{}{path}", srv.base)).json(&json!({})),
            "DELETE" => http.delete(format!("{}{path}", srv.base)),
            _ => http.get(format!("{}{path}", srv.base)),
        };
        let resp = req
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "route {method} {path}"
        );
        let body: Value = resp.json().await.unwrap();
        assert_eq!(
            body["error"],
            json!("ring_disabled"),
            "route {method} {path}"
        );
    }

    // Legacy /api/chat still works as before.
    let chat = http
        .post(format!("{}/api/chat", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "bot": "lead", "message": "hello", "attachments": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status(), StatusCode::OK);
    let chat_text = chat.text().await.unwrap();
    assert!(chat_text.contains("Chat works normally."));
    assert!(!srv.audit_store.events_since(0).unwrap().is_empty());
}
