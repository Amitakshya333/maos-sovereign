use futures_util::StreamExt;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign_agent::ring::{sha256_file, DraftStatus, OpStatus, RingStore};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct CrashEnv {
    root: PathBuf,
    cfg_path: PathBuf,
    data_dir: PathBuf,
    downloads: PathBuf,
    desktop: PathBuf,
    documents: PathBuf,
    script_path: PathBuf,
    port: u16,
}

impl CrashEnv {
    fn new(label: &str, extra_toml: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pid = std::process::id();
        let root = std::env::temp_dir().join(format!("maos_ring_crash_{label}_{pid}_{nanos}"));
        let data_dir = root.join("data");
        let workspace_dir = root.join("workspace");
        let bots_dir = root.join("bots");
        let recipes_dir = root.join("recipes");
        let downloads = root.join("roots").join("downloads");
        let desktop = root.join("roots").join("desktop");
        let documents = root.join("roots").join("documents");

        for d in [
            &data_dir,
            &workspace_dir,
            &bots_dir,
            &downloads,
            &desktop,
            &documents,
        ] {
            fs::create_dir_all(d).unwrap();
        }
        copy_dir_toml(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../recipes"),
            &recipes_dir,
        );
        fs::write(
            bots_dir.join("lead.toml"),
            "id = \"lead\"\nname = \"Lead Engineer\"\ndescription = \"Coordinates tasks\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Coordinate.\"\n",
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let cfg_path = root.join("sovereign.toml");
        let toml_text = format!(
            r#"[server]
bind_host = "127.0.0.1"
port = {port}
data_dir = "./data"
workspace_root = "./workspace"
bots_dir = "./bots"

[ring]
enabled = true
recipes_dir = "./recipes"

[ring.roots]
downloads = "./roots/downloads"
desktop = "./roots/desktop"
documents = "./roots/documents"
{extra_toml}
"#
        );
        fs::write(&cfg_path, toml_text).unwrap();

        Self {
            script_path: root.join("scripted_llm.json"),
            root,
            cfg_path,
            data_dir,
            downloads,
            desktop,
            documents,
            port,
        }
    }

    fn set_scripted_outputs(&self, outputs: &[String]) {
        fs::write(&self.script_path, serde_json::to_string(outputs).unwrap()).unwrap();
    }

    fn store(&self) -> RingStore {
        RingStore::open(self.data_dir.join("ring").join("ring.sqlite")).unwrap()
    }
}

impl Drop for CrashEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct DaemonChild {
    child: Child,
    base_url: String,
    token: String,
}

impl DaemonChild {
    async fn spawn(env: &CrashEnv) -> Self {
        let _ = fs::remove_file(env.data_dir.join("daemon.token"));

        let child = Command::new(env!("CARGO_BIN_EXE_sovereign"))
            .env("SOVEREIGN_TEST_SCRIPTED_LLM", &env.script_path)
            .env("NO_COLOR", "1")
            .args([
                "--config",
                env.cfg_path.to_str().unwrap(),
                "daemon",
                "--port",
                &env.port.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed spawning sovereign daemon");

        let mut guard = Self {
            child,
            base_url: format!("http://127.0.0.1:{}", env.port),
            token: String::new(),
        };

        let client = reqwest::Client::new();
        let token_path = env.data_dir.join("daemon.token");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(Some(status)) = guard.child.try_wait() {
                panic!("sovereign daemon exited unexpectedly with {status}");
            }
            if let Ok(tok) = fs::read_to_string(&token_path) {
                let tok = tok.trim().to_owned();
                if !tok.is_empty() {
                    if let Ok(resp) = client
                        .get(format!("{}/health", guard.base_url))
                        .send()
                        .await
                    {
                        if resp.status() == StatusCode::OK {
                            guard.token = tok;
                            break;
                        }
                    }
                }
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for spawned sovereign daemon /health");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        guard
    }

    fn kill_and_wait(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

fn collect_file_hashes_sorted(roots: &[&Path]) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.is_file() {
                out.push(sha256_file(&p).unwrap());
            }
        }
    }
    let mut hashes = Vec::new();
    for root in roots {
        walk(root, &mut hashes);
    }
    hashes.sort();
    hashes
}

async fn start_run(client: &reqwest::Client, daemon: &DaemonChild, prompt: &str) -> String {
    let resp = client
        .post(format!("{}/api/ring/runs", daemon.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .json(&json!({
            "prompt": prompt,
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let val: Value = resp.json().await.unwrap();
    val["run_id"].as_str().unwrap().to_owned()
}

async fn get_run(client: &reqwest::Client, daemon: &DaemonChild, run_id: &str) -> Value {
    client
        .get(format!("{}/api/ring/runs/{run_id}", daemon.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn parse_sse_frame(frame: &str) -> Option<(Option<i64>, String, Value)> {
    let mut seq = None;
    let mut event = None;
    let mut data_lines = Vec::new();
    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("id:") {
            seq = rest.trim().parse::<i64>().ok();
        } else if let Some(rest) = line.strip_prefix("event:") {
            event = Some(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    let ev = event?;
    let data_str = data_lines.join("\n");
    let data = serde_json::from_str::<Value>(&data_str).ok()?;
    Some((seq, ev, data))
}

async fn wait_for_sse_event(
    client: &reqwest::Client,
    daemon: &DaemonChild,
    run_id: &str,
    after: i64,
    wanted_event: &str,
) -> Option<(i64, Value)> {
    let resp = client
        .get(format!(
            "{}/api/ring/runs/{run_id}/events?after={after}",
            daemon.base_url
        ))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout_at(deadline, stream.next()).await {
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find("\n\n") {
            let frame = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            if let Some((seq_opt, ev_name, data)) = parse_sse_frame(&frame) {
                if ev_name == wanted_event {
                    return Some((seq_opt.unwrap_or(0), data));
                }
            }
        }
    }
    None
}

async fn wait_for_status(
    client: &reqwest::Client,
    daemon: &DaemonChild,
    run_id: &str,
    wanted: &[&str],
) -> Value {
    for _ in 0..300 {
        let v = get_run(client, daemon, run_id).await;
        if let Some(st) = v["run"]["status"].as_str() {
            if wanted.contains(&st) {
                if st == "waiting_approval" && v["pending_approval"]["id"].as_str().is_none() {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    continue;
                }
                return v;
            }
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("timed out waiting for status {:?}", wanted);
}

async fn approve_step(client: &reqwest::Client, daemon: &DaemonChild, approval_id: &str) {
    let resp = client
        .post(format!("{}/api/approvals/{approval_id}", daemon.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

fn spawn_counting_smtp_sink() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let count_bg = Arc::clone(&count);
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            count_bg.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(b"220 localhost ESMTP\r\n");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let upper = line.to_ascii_uppercase();
                if upper.starts_with("QUIT") {
                    let _ = stream.write_all(b"221 Bye\r\n");
                    break;
                } else if upper.starts_with("DATA") {
                    let _ = stream.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n");
                } else if line.trim() == "." {
                    let _ = stream.write_all(b"250 Queued\r\n");
                } else {
                    let _ = stream.write_all(b"250 OK\r\n");
                }
                line.clear();
            }
        }
    });
    (port, count)
}

#[tokio::test]
async fn kill_before_approval_then_resume_asks_again() {
    let env = CrashEnv::new("before_approval", "");
    fs::write(env.downloads.join("inv.pdf"), b"invoice-payload").unwrap();
    env.set_scripted_outputs(&[
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Projects" }
        })
        .to_string(),
        json!({ "name_filter": null }).to_string(),
        json!({ "groups": [{ "folder": "Invoices", "files": ["f1"] }] }).to_string(),
    ]);

    let client = reqwest::Client::new();
    let mut child1 = DaemonChild::spawn(&env).await;
    let run_id = start_run(
        &client,
        &child1,
        "Organize my Downloads into project folders on the Desktop",
    )
    .await;

    let run_waiting = wait_for_status(&client, &child1, &run_id, &["waiting_approval"]).await;
    assert!(run_waiting["pending_approval"]["id"].as_str().is_some());
    let max_seq_before = run_waiting["last_seq"].as_i64().unwrap_or(0);

    child1.kill_and_wait();

    // Restart with fresh post-resume LLM response (`a.move` fill_args asks approval again).
    env.set_scripted_outputs(&[
        json!({ "groups": [{ "folder": "Invoices", "files": ["f1"] }] }).to_string(),
    ]);
    let child2 = DaemonChild::spawn(&env).await;

    let store = env.store();
    assert_eq!(store.user_version().unwrap(), 1);
    let after_restart = get_run(&client, &child2, &run_id).await;
    assert_eq!(after_restart["run"]["status"], json!("interrupted"));

    let audit_text = fs::read_to_string(env.data_dir.join("audit.jsonl")).unwrap();
    assert!(audit_text.contains("\"kind\":\"ring_run_interrupted\""));

    let resume_resp = client
        .post(format!("{}/api/ring/runs/{run_id}/resume", child2.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", child2.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);

    let resumed_waiting = wait_for_status(&client, &child2, &run_id, &["waiting_approval"]).await;
    let replayed_apr = wait_for_sse_event(
        &client,
        &child2,
        &run_id,
        max_seq_before,
        "approval_required",
    )
    .await;
    assert!(
        replayed_apr.is_some(),
        "resume after crash before approval must emit approval_required again"
    );
    let new_aid = resumed_waiting["pending_approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    approve_step(&client, &child2, &new_aid).await;

    wait_for_status(&client, &child2, &run_id, &["completed"]).await;
    assert!(env.desktop.join("Projects/Invoices/inv.pdf").exists());
    assert!(!env.downloads.join("inv.pdf").exists());
}

#[tokio::test]
async fn kill_mid_batch_loses_no_file_and_resume_finishes() {
    let env = CrashEnv::new("mid_batch", "");
    for i in 0..200 {
        fs::write(
            env.downloads.join(format!("doc_{i:03}.txt")),
            format!("payload-{i:03}").as_bytes(),
        )
        .unwrap();
    }
    let before_hashes = collect_file_hashes_sorted(&[&env.downloads, &env.desktop, &env.documents]);
    assert_eq!(before_hashes.len(), 200);

    env.set_scripted_outputs(&[
        json!({
            "source": { "root": "downloads", "rel": "" },
            "dest": { "root": "desktop", "rel": "Sorted" }
        })
        .to_string(),
        json!({ "by": "type" }).to_string(),
    ]);

    let client = reqwest::Client::new();
    let mut child1 = DaemonChild::spawn(&env).await;
    let run_id = start_run(&client, &child1, "Sort my Downloads by type into Desktop").await;

    let run_waiting = wait_for_status(&client, &child1, &run_id, &["waiting_approval"]).await;
    let aid = run_waiting["pending_approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    approve_step(&client, &child1, &aid).await;

    let store = env.store();
    let poll_start = Instant::now();
    let killed_jid = loop {
        if let Ok(pending) = store.list_pending_journals() {
            if let Some((j, ops)) = pending.into_iter().find(|(j, _)| j.run_id == run_id) {
                let done = ops.iter().filter(|o| o.status == OpStatus::Done).count();
                let pend = ops.iter().filter(|o| o.status == OpStatus::Pending).count();
                if (done >= 1 && pend >= 1)
                    || (poll_start.elapsed() > Duration::from_secs(2) && !ops.is_empty())
                {
                    break j.journal_id;
                }
            }
        }
        if poll_start.elapsed() > Duration::from_secs(10) {
            panic!("timed out waiting for pending 200-file journal");
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    };
    child1.kill_and_wait();

    env.set_scripted_outputs(&[]);
    let child2 = DaemonChild::spawn(&env).await;

    let (_, reconciled_ops) = store
        .load_journal(&killed_jid)
        .unwrap()
        .expect("reconciled journal must exist");
    assert!(!reconciled_ops.is_empty());
    assert!(
        reconciled_ops
            .iter()
            .all(|op| matches!(op.status, OpStatus::Done | OpStatus::Failed)),
        "after startup reconcile, zero journal ops may remain pending"
    );
    assert!(store.list_pending_journals().unwrap().is_empty());

    let quarantine = env.data_dir.join("ring").join("quarantine");
    let after_reconcile_hashes =
        collect_file_hashes_sorted(&[&env.downloads, &env.desktop, &quarantine]);
    assert_eq!(after_reconcile_hashes, before_hashes);

    let after_restart = get_run(&client, &child2, &run_id).await;
    assert_eq!(after_restart["run"]["status"], json!("interrupted"));

    let resume_resp = client
        .post(format!("{}/api/ring/runs/{run_id}/resume", child2.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", child2.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);

    let finished = wait_for_status(
        &client,
        &child2,
        &run_id,
        &["completed", "partial", "waiting_approval"],
    )
    .await;
    if finished["run"]["status"] == json!("waiting_approval") {
        let aid2 = finished["pending_approval"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        approve_step(&client, &child2, &aid2).await;
        wait_for_status(&client, &child2, &run_id, &["completed", "partial"]).await;
    }

    let final_hashes = collect_file_hashes_sorted(&[&env.downloads, &env.desktop, &quarantine]);
    assert_eq!(final_hashes, before_hashes);
}

#[tokio::test]
async fn kill_during_queued_email_sends_nothing() {
    let (smtp_port, sink_count) = spawn_counting_smtp_sink();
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
    let env = CrashEnv::new("queued_mail", &mail_toml);
    env.set_scripted_outputs(&[
        json!({ "recipient": "priya@plant.local" }).to_string(),
        json!({ "subject": "Update", "body": "Crash test check." }).to_string(),
    ]);

    let client = reqwest::Client::new();
    let mut child1 = DaemonChild::spawn(&env).await;
    let run_id = start_run(
        &client,
        &child1,
        "Email priya@plant.local that crash test check is ready",
    )
    .await;

    let run_waiting = wait_for_status(&client, &child1, &run_id, &["waiting_approval"]).await;
    let draft_id = run_waiting["pending_approval"]["preview"]["draft_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let aid = run_waiting["pending_approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    approve_step(&client, &child1, &aid).await;

    // Wait until draft is queued (`undo_available` event emitted), then kill inside 5s send window.
    let queued_seen = wait_for_sse_event(&client, &child1, &run_id, 0, "undo_available")
        .await
        .is_some();
    assert!(queued_seen, "expected undo_available queued-email event");
    child1.kill_and_wait();
    assert_eq!(sink_count.load(Ordering::SeqCst), 0);

    // Restart daemon -> queued drafts must be cancelled and never sent.
    env.set_scripted_outputs(&[]);
    let child2 = DaemonChild::spawn(&env).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sink_count.load(Ordering::SeqCst), 0);

    let after_restart = get_run(&client, &child2, &run_id).await;
    assert_eq!(after_restart["run"]["status"], json!("interrupted"));

    let audit_text = fs::read_to_string(env.data_dir.join("audit.jsonl")).unwrap();
    assert!(audit_text.contains("\"kind\":\"ring_mail_cancelled\""));
    assert!(audit_text.contains("\"kind\":\"ring_run_interrupted\""));

    let draft = env
        .store()
        .get_draft(&draft_id)
        .unwrap()
        .expect("cancelled draft row exists");
    assert_eq!(draft.status, DraftStatus::Cancelled);
}
