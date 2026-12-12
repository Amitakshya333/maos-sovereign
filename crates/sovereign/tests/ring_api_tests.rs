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
use sovereign_agent::AgentLlm;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole, ToolCall};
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
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("maos_ring_api_{label}_{pid}_{nanos}"));
        fs::create_dir_all(&path).unwrap();
        Self {
            path,
            cleanup_files: Vec::new(),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn track_cleanup(&mut self, file: PathBuf) {
        self.cleanup_files.push(file);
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

struct MockChatLlm {
    steps: Mutex<VecDeque<CompletionResponse>>,
}

impl MockChatLlm {
    fn new(steps: Vec<CompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
        })
    }
}

#[async_trait]
impl AgentLlm for MockChatLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> sovereign_types::Result<CompletionResponse> {
        let resp = self.steps.lock().unwrap().pop_front().ok_or_else(|| {
            sovereign_types::SovereignError::Internal("no more mock steps".into())
        })?;
        if !resp.content.is_empty() {
            let _ = delta_tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

struct TestServer {
    tmp: TempDirGuard,
    base: String,
    token: String,
    downloads: PathBuf,
    desktop: PathBuf,
    documents: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn shipped_recipes_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes")
}

fn copy_dir_toml(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            fs::copy(&path, dst.join(path.file_name().unwrap())).unwrap();
        }
    }
}

async fn spawn_daemon(
    label: &str,
    ring_enabled: bool,
    llm: Option<Arc<dyn AgentLlm>>,
) -> TestServer {
    spawn_daemon_with_mail(label, ring_enabled, "", llm).await
}

async fn spawn_daemon_with_mail(
    label: &str,
    ring_enabled: bool,
    mail_toml: &str,
    llm: Option<Arc<dyn AgentLlm>>,
) -> TestServer {
    let mut tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("data");
    let workspace_dir = tmp.path().join("workspace");
    let bots_dir = tmp.path().join("bots");
    let recipes_dir = tmp.path().join("recipes");
    let downloads = tmp.path().join("roots").join("downloads");
    let desktop = tmp.path().join("roots").join("desktop");
    let documents = tmp.path().join("roots").join("documents");

    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_dir).unwrap();
    fs::create_dir_all(&bots_dir).unwrap();
    fs::create_dir_all(&downloads).unwrap();
    fs::create_dir_all(&desktop).unwrap();
    fs::create_dir_all(&documents).unwrap();
    copy_dir_toml(&shipped_recipes_dir(), &recipes_dir);

    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Lead Engineer\"\ndescription = \"Coordinates tasks\"\nmodel_role = \"reasoning\"\ntools = [\"write_file\"]\nsystem_prompt = \"Coordinate.\"\n",
    )
    .unwrap();
    fs::write(
        bots_dir.join("analyst.toml"),
        "id = \"analyst\"\nname = \"Plant Analyst\"\ndescription = \"Analyzes files\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Analyze.\"\n",
    )
    .unwrap();

    let cfg_path = tmp.path().join("sovereign.toml");
    let toml_text = format!(
        r#"[server]
bind_host = "127.0.0.1"
port = 0
data_dir = "./data"
workspace_root = "./workspace"
bots_dir = "./bots"

[ring]
enabled = {ring_enabled}
recipes_dir = "./recipes"

[ring.roots]
downloads = "./roots/downloads"
desktop = "./roots/desktop"
documents = "./roots/documents"
{mail_toml}
"#,
    );
    fs::write(&cfg_path, toml_text).unwrap();

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    tmp.track_cleanup(audit.key_path().to_path_buf());
    audit.append(json!({ "kind": "test_boot" })).unwrap();

    let services = build_app_services(&cfg, audit, llm).unwrap();
    if let Some(ref ring) = services.ring {
        ring.startup().await.unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    TestServer {
        tmp,
        base: format!("http://{addr}"),
        token,
        downloads,
        desktop,
        documents,
        handle,
    }
}

fn parse_sse_frame(frame: &str) -> Option<(Option<String>, String, Value)> {
    let mut id_line = None;
    let mut ev_name = "message".to_owned();
    let mut data_lines = Vec::new();
    for line in frame.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("id:") {
            id_line = Some(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("event:") {
            ev_name = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_owned());
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    let val = serde_json::from_str(&data_lines.join("\n")).ok()?;
    Some((id_line, ev_name, val))
}

fn tree_snapshot(dirs: &[(&str, &Path)]) -> Vec<(String, Vec<u8>)> {
    fn walk(prefix: &str, base: &Path, cur: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        if !cur.exists() {
            return;
        }
        for entry in fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                walk(prefix, base, &path, out);
            } else {
                out.push((format!("{prefix}:{rel}"), fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    for (prefix, root) in dirs {
        walk(prefix, root, root, &mut out);
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

async fn wait_for_run_status(
    client: &reqwest::Client,
    srv: &TestServer,
    run_id: &str,
    want: &[&str],
) -> Value {
    for _ in 0..100 {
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for run {run_id} status in {want:?}");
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

async fn start_file_organize(client: &reqwest::Client, srv: &TestServer) -> String {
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
    resp.json::<Value>().await.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn approve_pending(
    client: &reqwest::Client,
    srv: &TestServer,
    run_id: &str,
    exclude_ops: Option<Vec<usize>>,
) -> Value {
    let run_state = wait_for_run_status(client, srv, run_id, &["waiting_approval"]).await;
    let apr_id = run_state["pending_approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = match exclude_ops {
        Some(ops) => json!({ "allow": true, "exclude_ops": ops }),
        None => json!({ "allow": true }),
    };
    let dec = client
        .post(format!("{}/api/approvals/{apr_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(dec.status(), StatusCode::OK);
    dec.json().await.unwrap()
}

#[test]
fn config_without_ring_table_parses_and_ring_is_off() {
    let tmp = TempDirGuard::new("no_ring");
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 7341\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
    )
    .unwrap();
    let cfg = SovereignConfig::load(Some(&cfg_path), None).unwrap();
    assert!(!cfg.ring.enabled);
}

#[test]
fn config_startup_validation_table() {
    struct Case {
        name: &'static str,
        ring_toml: &'static str,
        needle: &'static str,
    }
    let cases = [
        Case {
            name: "mode_organisation",
            ring_toml: "[ring]\nenabled = true\nmode = \"organisation\"\n",
            needle: "organisation",
        },
        Case {
            name: "mail_reader_imap",
            ring_toml: "[ring]\nenabled = true\n[ring.mail]\nreader = \"imap\"\n",
            needle: "imap",
        },
        Case {
            name: "smtp_tls_none_non_loopback",
            ring_toml: "[ring]\nenabled = true\n[ring.mail]\nsmtp_host = \"10.0.0.5\"\nsmtp_tls = \"none\"\n",
            needle: "smtp_tls",
        },
        Case {
            name: "smtp_host_outside_allowed_cidrs",
            ring_toml: "[ring]\nenabled = true\n[ring.mail]\nsmtp_host = \"93.184.216.34\"\nsmtp_tls = \"starttls\"\n",
            needle: "allowed_host_cidrs",
        },
        Case {
            name: "root_overlaps_data_dir",
            ring_toml: "[ring]\nenabled = true\n[ring.roots]\ndownloads = \"./data/downloads\"\n",
            needle: "overlaps",
        },
        Case {
            name: "demo_server_bin_missing_sha256",
            ring_toml: "[ring]\nenabled = true\n[ring.mail.demo_server]\nbin = \"mailpit.exe\"\nsha256 = \"\"\n",
            needle: "sha256",
        },
    ];

    for case in cases {
        let tmp = TempDirGuard::new(case.name);
        let cfg_path = tmp.path().join("sovereign.toml");
        let full = format!(
            "[server]\nbind_host = \"127.0.0.1\"\nport = 7341\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n{}",
            case.ring_toml
        );
        fs::write(&cfg_path, full).unwrap();
        let err = SovereignConfig::load(Some(&cfg_path), None)
            .expect_err(&format!("case {} must fail validation", case.name));
        let msg = err.to_string();
        assert!(
            msg.contains(case.needle),
            "case {} error {:?} did not mention {:?}",
            case.name,
            msg,
            case.needle
        );
    }
}

#[tokio::test]
async fn ring_disabled_returns_404_ring_disabled_on_every_route() {
    let srv = spawn_daemon("disabled_404", false, None).await;
    let client = reqwest::Client::new();

    let gets = [
        "/api/ring/config",
        "/api/ring/runs",
        "/api/ring/runs/rr_missing",
        "/api/ring/undo",
        "/api/ring/recipes",
    ];
    for path in gets {
        let resp = client
            .get(format!("{}{}", srv.base, path))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "GET {path}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["error"], "ring_disabled", "GET {path}");
    }

    let post_resp = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "prompt": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::NOT_FOUND);
    let post_body: Value = post_resp.json().await.unwrap();
    assert_eq!(post_body["error"], "ring_disabled");
}

#[tokio::test]
async fn chat_endpoint_unchanged_when_ring_enabled() {
    let llm = MockChatLlm::new(vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_write".into(),
                name: "write_file".into(),
                arguments: json!({
                    "path": "notes/ring_compat.md",
                    "content": "chat intact"
                }),
            }],
            model: "mock-7b".into(),
            finish_reason: Some("tool_calls".into()),
            usage: None,
        },
        CompletionResponse {
            content: "Chat complete.".into(),
            tool_calls: Vec::new(),
            model: "mock-7b".into(),
            finish_reason: Some("stop".into()),
            usage: None,
        },
    ]);
    let srv = spawn_daemon("chat_unchanged", true, Some(llm)).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{}/api/chat", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "bot": "lead",
            "message": "Write a short note",
            "attachments": []
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut seen_events = Vec::new();

    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        while let Some(pos) = buf.find("\n\n") {
            let frame = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            if let Some((_id, ev_name, data)) = parse_sse_frame(&frame) {
                if ev_name == "approval_required" {
                    let apr_id = data["id"].as_str().unwrap();
                    let apr_res = client
                        .post(format!("{}/api/approvals/{apr_id}", srv.base))
                        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
                        .json(&json!({ "allow": true }))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(apr_res.status(), StatusCode::OK);
                }
                seen_events.push(ev_name);
            }
        }
    }

    assert!(seen_events.contains(&"tool_call".to_owned()));
    assert!(seen_events.contains(&"approval_required".to_owned()));
    assert!(seen_events.contains(&"token".to_owned()));
    assert!(seen_events.contains(&"done".to_owned()));
    assert!(srv
        .tmp
        .path()
        .join("workspace")
        .join("notes")
        .join("ring_compat.md")
        .is_file());
}

#[tokio::test]
async fn ring_routes_require_bearer_token() {
    let srv = spawn_daemon("auth_required", true, None).await;
    let client = reqwest::Client::new();

    for path in [
        "/api/ring/config",
        "/api/ring/runs",
        "/api/ring/undo",
        "/api/ring/recipes",
    ] {
        let resp = client
            .get(format!("{}{}", srv.base, path))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "GET {path}");
    }

    let post_resp = client
        .post(format!("{}/api/ring/runs", srv.base))
        .json(&json!({ "prompt": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ring_config_lists_roots_without_absolute_paths() {
    fn assert_no_abs_paths(val: &Value) {
        match val {
            Value::String(s) => {
                assert!(!s.contains(":\\"), "windows abs path leaked: {s}");
                assert!(
                    !s.starts_with('/') || s.starts_with("/api/"),
                    "unix abs path leaked: {s}"
                );
            }
            Value::Array(arr) => arr.iter().for_each(assert_no_abs_paths),
            Value::Object(map) => map.values().for_each(assert_no_abs_paths),
            _ => {}
        }
    }

    let srv = spawn_daemon("config_roots", true, None).await;
    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/api/ring/config", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["enabled"], true);
    let roots = body["roots"].as_array().unwrap();
    assert!(!roots.is_empty());
    assert_no_abs_paths(&body);
}

#[tokio::test]
async fn post_run_returns_run_id_then_409_run_active() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("run_active_409", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    wait_for_run_status(&client, &srv, &run_id, &["waiting_approval"]).await;

    let snap: Value = client
        .get(format!("{}/api/ring/runs/{run_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let thread_id = snap["run"]["thread_id"]
        .as_str()
        .expect("run summary includes thread_id")
        .to_owned();

    // Starting without thread_id opens a concurrent independent thread (CL-02).
    let other_thread = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Find all pdf files in Downloads",
            "auto_approve": "none",
            "client": "api"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(other_thread.status(), StatusCode::CREATED);
    let other_json: Value = other_thread.json().await.unwrap();
    assert_ne!(other_json["thread_id"].as_str(), Some(thread_id.as_str()));
    if let Some(other_id) = other_json["run_id"].as_str() {
        let _ = client
            .post(format!("{}/api/ring/runs/{other_id}/cancel", srv.base))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await;
    }

    // Starting on the SAME thread while active still returns 409 run_active.
    let second = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Organize my Downloads into project folders on the Desktop",
            "auto_approve": "none",
            "client": "api",
            "thread_id": thread_id,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let second_json: Value = second.json().await.unwrap();
    assert_eq!(second_json["run_id"], run_id);

    let _ = client
        .post(format!("{}/api/ring/runs/{run_id}/cancel", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
}

#[tokio::test]
async fn events_stream_has_id_lines_and_replays_after_seq() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("sse_replay", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    approve_pending(&client, &srv, &run_id, None).await;
    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;

    let resp1 = client
        .get(format!("{}/api/ring/runs/{run_id}/events", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);

    let mut all_ids = Vec::new();
    let mut stream1 = resp1.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream1.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        while let Some(pos) = buf.find("\n\n") {
            let frame = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            if let Some((id_opt, ev_name, _)) = parse_sse_frame(&frame) {
                let id_num: i64 = id_opt
                    .unwrap_or_else(|| panic!("event {ev_name} missing id line"))
                    .parse()
                    .unwrap();
                all_ids.push(id_num);
            }
        }
    }
    assert!(
        all_ids.len() >= 5,
        "expected at least 5 events, got {all_ids:?}"
    );
    assert_eq!(all_ids[0], 1);

    let resp2 = client
        .get(format!(
            "{}/api/ring/runs/{run_id}/events?after=3",
            srv.base
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let mut replay_ids = Vec::new();
    let mut stream2 = resp2.bytes_stream();
    let mut buf2 = String::new();
    while let Some(chunk) = stream2.next().await {
        buf2.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        while let Some(pos) = buf2.find("\n\n") {
            let frame = buf2[..pos].to_owned();
            buf2 = buf2[pos + 2..].to_owned();
            if let Some((id_opt, _ev_name, _)) = parse_sse_frame(&frame) {
                replay_ids.push(id_opt.unwrap().parse::<i64>().unwrap());
            }
        }
    }
    assert_eq!(replay_ids[0], 4);
}

#[tokio::test]
async fn dropping_the_stream_does_not_cancel_the_run() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("drop_no_cancel", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;

    let resp = client
        .get(format!("{}/api/ring/runs/{run_id}/events", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.bytes_stream();
    let _first_chunk = stream.next().await.unwrap().unwrap();
    drop(stream);

    tokio::time::sleep(Duration::from_millis(100)).await;
    let body =
        wait_for_run_status(&client, &srv, &run_id, &["waiting_approval", "completed"]).await;
    let status = body["run"]["status"].as_str().unwrap();
    assert_ne!(status, "cancelled");
}

#[tokio::test]
async fn approval_with_exclude_ops_applies_the_rest() {
    let llm = file_organize_llm(&["f1", "f2"]);
    let srv = spawn_daemon("exclude_ops", true, Some(llm)).await;
    fs::create_dir_all(srv.desktop.join("Projects").join("Invoices")).unwrap();
    fs::write(srv.downloads.join("a.pdf"), b"alpha").unwrap();
    fs::write(srv.downloads.join("b.pdf"), b"beta").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    approve_pending(&client, &srv, &run_id, Some(vec![0])).await;

    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;
    assert!(srv.downloads.join("a.pdf").is_file(), "excluded op 0 stays");
    assert!(
        !srv.downloads.join("b.pdf").is_file(),
        "included op 1 moves"
    );
    assert!(
        srv.desktop
            .join("Projects")
            .join("Invoices")
            .join("b.pdf")
            .is_file(),
        "included op 1 reaches destination"
    );
}

#[tokio::test]
async fn old_approval_body_still_works() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("old_approval", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    let dec_json = approve_pending(&client, &srv, &run_id, None).await;
    assert_eq!(dec_json["decision"], "allowed");

    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;
    assert!(srv
        .desktop
        .join("Projects")
        .join("Invoices")
        .join("inv.pdf")
        .is_file());
}

#[tokio::test]
async fn undo_endpoint_restores_tree_and_second_undo_is_409_not_undoable() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("undo_409", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf-payload").unwrap();
    let before = tree_snapshot(&[
        ("downloads", &srv.downloads),
        ("desktop", &srv.desktop),
        ("documents", &srv.documents),
    ]);
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    approve_pending(&client, &srv, &run_id, None).await;
    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;

    let during = tree_snapshot(&[
        ("downloads", &srv.downloads),
        ("desktop", &srv.desktop),
        ("documents", &srv.documents),
    ]);
    assert_ne!(before, during);

    let undo_list: Value = client
        .get(format!("{}/api/ring/undo", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let journals = undo_list["journals"].as_array().unwrap();
    assert_eq!(journals.len(), 1);
    let journal_id = journals[0]["journal_id"].as_str().unwrap().to_owned();

    let undo1 = client
        .post(format!("{}/api/ring/undo/{journal_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(undo1.status(), StatusCode::OK);
    let after = tree_snapshot(&[
        ("downloads", &srv.downloads),
        ("desktop", &srv.desktop),
        ("documents", &srv.documents),
    ]);
    assert_eq!(before, after);

    let undo2 = client
        .post(format!("{}/api/ring/undo/{journal_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(undo2.status(), StatusCode::CONFLICT);
    let err_json: Value = undo2.json().await.unwrap();
    assert!(err_json["error"].as_str().unwrap().contains("not_undoable"));
}

#[tokio::test]
async fn cancel_and_resume_wrong_state_return_409() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("wrong_state_409", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    approve_pending(&client, &srv, &run_id, None).await;
    wait_for_run_status(&client, &srv, &run_id, &["completed"]).await;

    let resume_resp = client
        .post(format!("{}/api/ring/runs/{run_id}/resume", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::CONFLICT);
    let resume_json: Value = resume_resp.json().await.unwrap();
    assert!(resume_json["error"]
        .as_str()
        .unwrap()
        .contains("not_resumable"));

    let cancel_resp = client
        .post(format!("{}/api/ring/runs/{run_id}/cancel", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_resp.status(), StatusCode::CONFLICT);
    let cancel_json: Value = cancel_resp.json().await.unwrap();
    assert!(cancel_json["error"]
        .as_str()
        .unwrap()
        .contains("run_finished"));
}

#[tokio::test]
async fn contacts_and_memory_routes_crud() {
    let client = reqwest::Client::new();

    // 404 ring_disabled when Ring is off.
    let srv_off = spawn_daemon("contacts_mem_off", false, None).await;
    let r_off = client
        .get(format!("{}/api/ring/contacts", srv_off.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv_off.token))
        .send()
        .await
        .unwrap();
    assert_eq!(r_off.status(), StatusCode::NOT_FOUND);
    let r_mem_off = client
        .get(format!("{}/api/ring/memory", srv_off.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv_off.token))
        .send()
        .await
        .unwrap();
    assert_eq!(r_mem_off.status(), StatusCode::NOT_FOUND);

    // CRUD when Ring is enabled.
    let srv = spawn_daemon("contacts_mem_on", true, None).await;

    // Disallowed domain rejected with 400 invalid_input.
    let bad_c = client
        .post(format!("{}/api/ring/contacts", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "name": "Evil",
            "email": "evil@outside.com",
            "role": "vendor"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_c.status(), StatusCode::BAD_REQUEST);

    // Create, list/search, delete contact.
    let ok_c: Value = client
        .post(format!("{}/api/ring/contacts", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "name": "Priya Nair",
            "email": "priya.nair@plant.local",
            "role": "supervisor"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_c["ok"], true);
    let cid = ok_c["id"].as_i64().unwrap();

    let listed_c: Value = client
        .get(format!("{}/api/ring/contacts?q=supervisor", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed_c["contacts"].as_array().unwrap().len(), 1);
    assert_eq!(listed_c["contacts"][0]["email"], "priya.nair@plant.local");

    let del_c = client
        .delete(format!("{}/api/ring/contacts/{cid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_c.status(), StatusCode::OK);

    let after_del_c: Value = client
        .get(format!("{}/api/ring/contacts", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after_del_c["contacts"].as_array().unwrap().is_empty());

    // Create, list, delete memory item.
    let ok_m: Value = client
        .post(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "kind": "fact",
            "key": "plant_shift",
            "value": "06:00-14:00"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_m["ok"], true);
    let mid = ok_m["id"].as_i64().unwrap();

    let listed_m: Value = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed_m["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed_m["items"][0]["key"], "plant_shift");

    let del_m = client
        .delete(format!("{}/api/ring/memory/{mid}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_m.status(), StatusCode::OK);

    let after_del_m: Value = client
        .get(format!("{}/api/ring/memory", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after_del_m["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn http_mail_undo_and_cancel_cancel_queued_drafts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let smtp_port = listener.local_addr().unwrap().port();
    drop(listener);

    let mail_toml = format!(
        r#"
[ring.mail]
enabled = true
smtp_host = "127.0.0.1"
smtp_port = {smtp_port}
smtp_tls = "none"
from_address = "ring@plant.local"
allowed_recipient_domains = ["plant.local"]
send_delay_secs = 5
reader = "none"
"#
    );

    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({ "recipient": "priya@plant.local" }).to_string(),
        json!({ "subject": "Update", "body": "P-12 complete." }).to_string(),
        json!({ "recipient": "priya@plant.local" }).to_string(),
        json!({ "subject": "Follow-up update", "body": "P-12 complete." }).to_string(),
    ]));
    let srv = spawn_daemon_with_mail("http_mail_undo_cancel", true, &mail_toml, Some(llm)).await;
    let client = reqwest::Client::new();

    // 1. POST /api/ring/undo/{journal_id} inside send window -> 200 ok, second -> 409 not_undoable
    let start1: Value = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Email priya@plant.local that P-12 complete.",
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run1 = start1["run_id"].as_str().unwrap().to_owned();
    approve_pending(&client, &srv, &run1, None).await;

    let journal_id = loop {
        let undo_list: Value = client
            .get(format!("{}/api/ring/undo", srv.base))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = undo_list["journals"].as_array().unwrap();
        if let Some(first) = arr.first() {
            if first["kind"] == "email" {
                break first["journal_id"].as_str().unwrap().to_owned();
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let undo_ok = client
        .post(format!("{}/api/ring/undo/{journal_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(undo_ok.status(), StatusCode::OK);
    wait_for_run_status(&client, &srv, &run1, &["partial", "completed"]).await;

    let undo_again = client
        .post(format!("{}/api/ring/undo/{journal_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(undo_again.status(), StatusCode::CONFLICT);
    let err_j: Value = undo_again.json().await.unwrap();
    assert!(err_j["error"].as_str().unwrap().contains("not_undoable"));

    // 2. POST /api/ring/runs/{id}/cancel during send window -> cancels queued draft
    let start2: Value = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Email priya@plant.local that P-12 complete.",
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run2 = start2["run_id"].as_str().unwrap().to_owned();
    approve_pending(&client, &srv, &run2, None).await;

    loop {
        let undo_list: Value = client
            .get(format!("{}/api/ring/undo", srv.base))
            .header(AUTHORIZATION, format!("Bearer {}", srv.token))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if !undo_list["journals"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let cancel_resp = client
        .post(format!("{}/api/ring/runs/{run2}/cancel", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    wait_for_run_status(&client, &srv, &run2, &["cancelled"]).await;

    let undo_after_cancel: Value = client
        .get(format!("{}/api/ring/undo", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(undo_after_cancel["journals"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn plan_edit_on_started_step_is_409() {
    let llm = Arc::new(ScriptedLlm::new(vec![
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({
            "groups": [
                { "folder": "Alpha", "files": ["f1"] }
            ]
        })
        .to_string(),
    ]));
    let srv = spawn_daemon("plan_edit_409", true, Some(llm)).await;
    let client = reqwest::Client::new();
    fs::write(srv.downloads.join("doc1.txt"), "hello").unwrap();

    // Run `file_organize` -> `a.scan` and `a.existing` complete Done, `a.move` enters WaitingApproval.
    // Editing/removing `a.scan` (Done) or `a.move` (WaitingApproval) must 409 step_not_pending.
    let start_resp: Value = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Organize my Downloads into project folders on the Desktop",
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = start_resp["run_id"].as_str().unwrap().to_owned();

    wait_for_run_status(&client, &srv, &run_id, &["waiting_approval"]).await;

    let edit_done = client
        .post(format!("{}/api/ring/runs/{run_id}/plan", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "remove_steps": ["a.scan"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_done.status(), StatusCode::CONFLICT);
    let err_done: Value = edit_done.json().await.unwrap();
    assert!(
        err_done["error"]
            .as_str()
            .unwrap()
            .contains("step_not_pending"),
        "expected step_not_pending, got {err_done}"
    );

    let edit_waiting = client
        .post(format!("{}/api/ring/runs/{run_id}/plan", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "remove_steps": ["a.move"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_waiting.status(), StatusCode::CONFLICT);
    let err_wait: Value = edit_waiting.json().await.unwrap();
    assert!(err_wait["error"]
        .as_str()
        .unwrap()
        .contains("step_not_pending"));

    // Reject unknown field `reorder_steps` with 400 Bad Request (CONTRACTS C3).
    let edit_reorder = client
        .post(format!("{}/api/ring/runs/{run_id}/plan", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "reorder_steps": ["a.move", "a.existing"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_reorder.status(), StatusCode::BAD_REQUEST);

    // Cleanly cancel the active run so teardown is tidy.
    let _ = client
        .post(format!("{}/api/ring/runs/{run_id}/cancel", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await;
}

#[tokio::test]
async fn ring_v2_threads_steer_telemetry_profile_routes() {
    let llm = file_organize_llm(&["f1"]);
    let srv = spawn_daemon("ring_v2_routes", true, Some(llm)).await;
    fs::write(srv.downloads.join("inv.pdf"), b"pdf").unwrap();
    let client = reqwest::Client::new();

    let run_id = start_file_organize(&client, &srv).await;
    wait_for_run_status(&client, &srv, &run_id, &["waiting_approval"]).await;

    // 1. Thread list & detail include the active run.
    let threads: Value = client
        .get(format!("{}/api/ring/threads?limit=10", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let thread_id = threads["threads"][0]["thread_id"]
        .as_str()
        .expect("thread created")
        .to_owned();
    let detail: Value = client
        .get(format!("{}/api/ring/threads/{thread_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["runs"][0]["run_id"], run_id);

    // 2. Steer note + cancel work via POST /api/ring/runs/{id}/steer.
    let note_resp = client
        .post(format!("{}/api/ring/runs/{run_id}/steer", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "action": "note", "note": "Keep groups concise" }))
        .send()
        .await
        .unwrap();
    assert_eq!(note_resp.status(), StatusCode::OK);
    let cancel_steer = client
        .post(format!("{}/api/ring/runs/{run_id}/steer", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({ "action": "cancel" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_steer.status(), StatusCode::OK);

    // 3. Scoped telemetry record & query isolate scopes cleanly.
    let tel_a = client
        .post(format!("{}/api/ring/telemetry", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "scope_id": "plant_a",
            "source": "pump_sensor",
            "metric_key": "vibration_rms",
            "metric_val": "5.2",
            "tags": "p12,bearing",
            "summary": "Pump P-12 vibration RMS 5.2 mm/s exceeded limit",
            "raw_json": "{\"rms\":5.2}"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tel_a.status(), StatusCode::CREATED);

    let query_b: Value = client
        .get(format!(
            "{}/api/ring/telemetry?q=vibration&scope=plant_b",
            srv.base
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(query_b["items"].as_array().unwrap().len(), 0);

    let query_a: Value = client
        .get(format!(
            "{}/api/ring/telemetry?q=vibration&scope=plant_a",
            srv.base
        ))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(query_a["items"].as_array().unwrap().len(), 1);

    // 4. Profile PUT / GET / DELETE CRUD.
    let put_prof: Value = client
        .put(format!("{}/api/ring/profile", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "category": "style",
            "key": "email_tone",
            "value": "Direct bullet points with action items"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let prof_id = put_prof["item"]["id"].as_i64().unwrap();
    let del_prof = client
        .delete(format!("{}/api/ring/profile/{prof_id}", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_prof.status(), StatusCode::OK);

    let missing_thread = client
        .get(format!("{}/api/ring/threads/th_does_not_exist", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_thread.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ring_runs_normalizes_absolute_host_path_attachments_under_configured_roots() {
    let llm = MockChatLlm::new(vec![CompletionResponse {
        content: "Checked the attached file.".into(),
        tool_calls: Vec::new(),
        model: "mock-7b".into(),
        finish_reason: Some("stop".into()),
        usage: None,
    }]);
    let srv = spawn_daemon("abs_attach", true, Some(llm)).await;
    let abs_file = srv.tmp.path().join("workspace").join("sample_note.txt");
    std::fs::write(&abs_file, b"hello attachment").unwrap();

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, format!("Bearer {}", srv.token))
        .json(&json!({
            "prompt": "Summarize the attached file",
            "attachments": [abs_file.to_string_lossy().to_string()],
            "client": "gui"
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        status,
        StatusCode::CREATED,
        "absolute host attachment inside workspace root must be accepted: {body}"
    );
}
