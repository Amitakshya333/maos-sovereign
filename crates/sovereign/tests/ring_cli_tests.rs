#[allow(dead_code)]
#[path = "../../sovereign-agent/tests/common/scripted_llm.rs"]
mod scripted_llm;

use reqwest::header::AUTHORIZATION;
use scripted_llm::ScriptedLlm;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::ring_cli::format_file_ops_preview;
use sovereign::server::{build_app_state, build_router, generate_session_token};
use sovereign::services::build_app_services;
use sovereign_agent::ring::{FileOpPreviewItem, FileOpsCounts, FileOpsPreview, OpKind, VPath};
use sovereign_agent::AgentLlm;
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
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
        let path = std::env::temp_dir().join(format!("maos_ring_cli_{label}_{pid}_{nanos}"));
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

struct TestDaemon {
    _tmp: TempDirGuard,
    cfg_path: PathBuf,
    base_url: String,
    token: String,
    downloads: PathBuf,
    desktop: PathBuf,
    documents: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for TestDaemon {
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
) -> TestDaemon {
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
        "id = \"lead\"\nname = \"Lead Engineer\"\ndescription = \"Coordinates tasks\"\nmodel_role = \"reasoning\"\ntools = []\nsystem_prompt = \"Coordinate.\"\n",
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

    TestDaemon {
        _tmp: tmp,
        cfg_path,
        base_url: format!("http://{addr}"),
        token,
        downloads,
        desktop,
        documents,
        handle,
    }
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

fn file_find_llm(name_contains: &str) -> Arc<dyn AgentLlm> {
    Arc::new(ScriptedLlm::new(vec![
        json!({
            "root": { "root": "downloads", "rel": "" }
        })
        .to_string(),
        json!({
            "name_contains": name_contains,
            "file_type": null
        })
        .to_string(),
        "Found inv.pdf in downloads:/.".to_owned(),
    ]))
}

fn run_cli_cmd(
    cfg_path: &Path,
    base_url: &str,
    token: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sovereign"));
    cmd.env("SOVEREIGN_CONFIG", cfg_path);
    cmd.env("NO_COLOR", "1");
    cmd.arg("ring")
        .arg("--connect-only")
        .arg("--url")
        .arg(base_url)
        .arg("--token")
        .arg(token)
        .args(args);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    if let Some(bytes) = stdin_bytes {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(bytes).unwrap();
        drop(stdin);
    }
    child.wait_with_output().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_one_shot_prints_plan_and_done() {
    let llm = file_find_llm("inv");
    let daemon = spawn_daemon("one_shot_done", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(&cfg, &url, &tok, &["Find inv files in Downloads"], None)
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("ring rr_"), "missing header:\n{stdout}");
    assert!(
        stdout.contains("air-gapped"),
        "missing air-gapped header:\n{stdout}"
    );
    assert!(stdout.contains("PLAN"), "missing PLAN:\n{stdout}");
    assert!(
        stdout.contains("DONE  completed"),
        "missing DONE completed:\n{stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_dry_run_changes_nothing() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("dry_run", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();
    let before = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &[
                "--dry-run",
                "Organize my Downloads into project folders on the Desktop",
            ],
            None,
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("DRY RUN  move_files"),
        "missing DRY RUN move_files:\n{stdout}"
    );
    let after = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);
    assert_eq!(before, after);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_non_tty_denies_side_effects() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("non_tty_denies", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();
    let before = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &["Organize my Downloads into project folders on the Desktop"],
            None,
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(3),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("denied (no terminal): move_files"),
        "missing denial line:\n{stdout}"
    );
    let after = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);
    assert_eq!(before, after);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_json_lines_are_valid_and_end_with_done() {
    let llm = file_find_llm("inv");
    let daemon = spawn_daemon("json_lines", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &["--json", "Find inv files in Downloads"],
            None,
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(!lines.is_empty());
    let mut last_event = String::new();
    for line in &lines {
        let val: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("bad json {line}: {e}"));
        let obj = val.as_object().unwrap();
        assert!(obj.contains_key("seq"), "missing seq: {line}");
        assert!(obj.contains_key("event"), "missing event: {line}");
        assert!(obj.contains_key("data"), "missing data: {line}");
        last_event = obj["event"].as_str().unwrap().to_owned();
    }
    assert_eq!(last_event, "done");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_json_stdin_approval_applies_batch() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("json_stdin_allow", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();

    let code = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sovereign"))
            .env("SOVEREIGN_CONFIG", &cfg)
            .env("NO_COLOR", "1")
            .args([
                "ring",
                "--connect-only",
                "--url",
                &url,
                "--token",
                &tok,
                "--json",
                "Organize my Downloads into project folders on the Desktop",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let mut child_in = child.stdin.take().unwrap();
        let child_out = child.stdout.take().unwrap();
        let reader = BufReader::new(child_out);

        for line_res in reader.lines() {
            let line = line_res.unwrap();
            if line.trim().is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(&line).unwrap();
            if val["event"].as_str() == Some("approval_required") {
                let apr_id = val["data"]["id"].as_str().unwrap();
                let reply = json!({ "approve": apr_id, "allow": true });
                writeln!(child_in, "{reply}").unwrap();
                child_in.flush().unwrap();
            }
        }
        drop(child_in);
        child.wait().unwrap().code()
    })
    .await
    .unwrap();

    assert_eq!(code, Some(0));
    assert!(!daemon.downloads.join("inv.pdf").exists());
    assert!(daemon
        .desktop
        .join("Projects")
        .join("Invoices")
        .join("inv.pdf")
        .is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_json_stdin_eof_denies() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("json_stdin_eof", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &[
                "--json",
                "Organize my Downloads into project folders on the Desktop",
            ],
            None,
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "stdout:\n{stdout}");
    assert!(daemon.downloads.join("inv.pdf").is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_yes_safe_does_not_approve_confirm_tier() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("yes_safe_confirm", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &[
                "--yes-safe",
                "Organize my Downloads into project folders on the Desktop",
            ],
            None,
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "stdout:\n{stdout}");
    assert!(
        stdout.contains("denied (no terminal): move_files"),
        "expected confirm denial:\n{stdout}"
    );
    assert!(daemon.downloads.join("inv.pdf").is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_disabled_exits_2() {
    let daemon = spawn_daemon("disabled_exits_2", false, None).await;
    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();

    let out =
        tokio::task::spawn_blocking(move || run_cli_cmd(&cfg, &url, &tok, &["recipes"], None))
            .await
            .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr:\n{stderr}");
    assert!(
        stderr.contains("switched off") && stderr.contains("enabled = true"),
        "missing switched-off hint:\n{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_undo_restores_tree() {
    let llm = file_organize_llm(&["f1"]);
    let daemon = spawn_daemon("undo_restores", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf-payload").unwrap();
    let before = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);

    // Trigger & approve via daemon HTTP so we directly test `sovereign ring undo`.
    let client = reqwest::Client::new();
    let start = client
        .post(format!("{}/api/ring/runs", daemon.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .json(&json!({
            "prompt": "Organize my Downloads into project folders on the Desktop",
            "auto_approve": "none",
            "client": "cli"
        }))
        .send()
        .await
        .unwrap();
    let run_id = start.json::<Value>().await.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let apr_id = loop {
        let snap: Value = client
            .get(format!("{}/api/ring/runs/{run_id}", daemon.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if snap["run"]["status"].as_str() == Some("waiting_approval") {
            break snap["pending_approval"]["id"].as_str().unwrap().to_owned();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };

    client
        .post(format!("{}/api/approvals/{apr_id}", daemon.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
        .json(&json!({ "allow": true }))
        .send()
        .await
        .unwrap();

    loop {
        let snap: Value = client
            .get(format!("{}/api/ring/runs/{run_id}", daemon.base_url))
            .header(AUTHORIZATION, format!("Bearer {}", daemon.token))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if snap["run"]["status"].as_str() == Some("completed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let during = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);
    assert_ne!(before, during);

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || run_cli_cmd(&cfg, &url, &tok, &["undo"], None))
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let after = tree_snapshot(&[
        ("downloads", &daemon.downloads),
        ("desktop", &daemon.desktop),
        ("documents", &daemon.documents),
    ]);
    assert_eq!(before, after);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_cli_stdin_prompt_is_read_when_piped() {
    let prompt_text = "Find inv files in Downloads";
    let llm = file_find_llm("inv");
    let daemon = spawn_daemon("stdin_prompt", true, Some(llm)).await;
    fs::write(daemon.downloads.join("inv.pdf"), b"pdf").unwrap();

    let cfg = daemon.cfg_path.clone();
    let url = daemon.base_url.clone();
    let tok = daemon.token.clone();
    let out = tokio::task::spawn_blocking(move || {
        run_cli_cmd(
            &cfg,
            &url,
            &tok,
            &["--json"],
            Some(format!("{prompt_text}\n").as_bytes()),
        )
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let first: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(first["event"], "run_started");
    assert_eq!(first["data"]["prompt"], prompt_text);
}

#[test]
fn format_file_ops_preview_groups_by_folder_and_clips_at_five() {
    let mut ops = Vec::new();
    for (idx, (folder, name)) in [
        ("Beta", "b1.pdf"),
        ("Alpha", "a1.pdf"),
        ("Beta", "b2.pdf"),
        ("Alpha", "a2.pdf"),
        ("Gamma", "g1.pdf"),
        ("Alpha", "a3.pdf"),
        ("Gamma", "g2.pdf"),
    ]
    .into_iter()
    .enumerate()
    {
        ops.push(FileOpPreviewItem {
            idx,
            op: OpKind::Move,
            from: Some(VPath::from_parts("downloads", name).unwrap()),
            to: Some(VPath::from_parts("desktop", &format!("Projects/{folder}/{name}")).unwrap()),
            size: Some(100),
            conflict: None,
        });
    }
    let preview = FileOpsPreview {
        kind: "file_ops".to_owned(),
        journal_id: "jr_test01".to_owned(),
        counts: FileOpsCounts {
            r#move: 7,
            ..Default::default()
        },
        ops,
        truncated: false,
    };

    let rendered = format_file_ops_preview(&preview, false, &HashSet::new());
    let lines: Vec<&str> = rendered.lines().collect();
    // 5 clipped op lines (Alpha/ a1, a2, a3; Beta/ b1, b2) + "… 2 more" + "You can undo..."
    assert!(
        lines[0].contains("Alpha/") && lines[0].contains("a1.pdf"),
        "{rendered}"
    );
    assert!(
        lines[1].contains("Alpha/") && lines[1].contains("a2.pdf"),
        "{rendered}"
    );
    assert!(
        lines[2].contains("Alpha/") && lines[2].contains("a3.pdf"),
        "{rendered}"
    );
    assert!(
        lines[3].contains("Beta/") && lines[3].contains("b1.pdf"),
        "{rendered}"
    );
    assert!(
        lines[4].contains("Beta/") && lines[4].contains("b2.pdf"),
        "{rendered}"
    );
    assert!(
        rendered.contains("… 2 more   (v = view all)"),
        "expected clip line:\n{rendered}"
    );
    assert!(
        !rendered.contains("g1.pdf"),
        "6th/7th ops must be clipped:\n{rendered}"
    );
    assert!(!rendered.contains('\x1b'), "must not contain ANSI codes");
}
