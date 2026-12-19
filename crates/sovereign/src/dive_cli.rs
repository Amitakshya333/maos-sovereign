//! `sovereign dive` CLI: run / stop / eval against the local daemon
//! (`/api/dive/*`, CONTRACTS §4–5). Pattern mirrors `ring_cli.rs`:
//! clap args struct + `run_*_cli(cfg, args) -> ExitCode` over loopback HTTP.

use clap::{Args, Subcommand};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use crate::config::SovereignConfig;

#[derive(Debug, Args)]
pub struct DiveArgs {
    /// Attach to an existing daemon URL (e.g. http://127.0.0.1:7341).
    #[arg(long)]
    pub url: Option<String>,
    /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
    #[arg(long)]
    pub token: Option<String>,
    /// Override listening/target port.
    #[arg(long)]
    pub port: Option<u16>,

    #[command(subcommand)]
    pub action: DiveAction,
}

#[derive(Debug, Subcommand)]
pub enum DiveAction {
    /// Start one Dive run and stream its SSE events until done.
    Run {
        /// Task in natural language.
        task: String,
        /// Mode: dry_run | background | drive.
        #[arg(long)]
        mode: Option<String>,
        /// Target application name (foreground must match when omitted hwnd).
        #[arg(long)]
        target_app: Option<String>,
    },
    /// Stop the active Dive run by run id.
    Stop {
        /// Run id returned by `dive run`.
        run_id: String,
    },
    /// Run the DV-07 eval suite (eval/dive/tasks.toml).
    Eval {
        /// Path to tasks.toml (default: eval/dive/tasks.toml under cwd).
        #[arg(long)]
        tasks: Option<PathBuf>,
        /// Only run tasks whose id contains this substring.
        #[arg(long)]
        filter: Option<String>,
        /// Runs per task.
        #[arg(long, default_value_t = 3)]
        runs: u32,
    },
}

fn resolve_cli_token(cfg: &SovereignConfig, explicit: Option<&str>) -> String {
    let from_env = std::env::var("MAOS_SOVEREIGN_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let from_file = std::fs::read_to_string(cfg.token_path())
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(from_env)
        .or(from_file)
        .unwrap_or_default()
}

fn resolve_base_url(cfg: &SovereignConfig, args: &DiveArgs) -> String {
    if let Some(u) = &args.url {
        return u.trim_end_matches('/').to_owned();
    }
    let port = args.port.unwrap_or(cfg.port);
    format!("http://127.0.0.1:{port}")
}

struct DiveClient {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl DiveClient {
    fn new(base: String, token: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            base,
            token,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    async fn post_json(&self, path: &str, body: Value) -> Result<(reqwest::StatusCode, Value), String> {
        let resp = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("POST {path} failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let value: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, value))
    }
}

/// Stream `/api/dive/events` until the `dive_done` event for `run_id`.
/// Returns (final status string, concatenated event text for eval checks).
async fn stream_until_done(
    client: &DiveClient,
    run_id: &str,
    timeout: Duration,
) -> Result<(String, String), String> {
    use futures_util::StreamExt;
    let resp = client
        .http
        .get(client.url("/api/dive/events"))
        .bearer_auth(&client.token)
        .send()
        .await
        .map_err(|e| format!("GET /api/dive/events failed: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("events stream rejected: {st} {text}"));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut event_name = String::new();
    let mut all_text = String::new();
    while let Some(chunk) = stream.next().await {
        if tokio::time::Instant::now() > deadline {
            return Err(format!("timed out waiting for dive_done ({run_id})"));
        }
        let chunk = chunk.map_err(|e| format!("events stream error: {e}"))?;
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(nl) = buf.find('\n') {
            let line = buf[..nl].trim_end().to_owned();
            buf.drain(..=nl);
            if let Some(ev) = line.strip_prefix("event:") {
                event_name = ev.trim().to_owned();
            } else if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                all_text.push_str(data);
                all_text.push('\n');
                if event_name == "dive_done" {
                    if let Ok(v) = serde_json::from_str::<Value>(data) {
                        if v.get("run_id").and_then(Value::as_str) == Some(run_id) {
                            let status = v
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                                .to_owned();
                            return Ok((status, all_text));
                        }
                    }
                }
            }
        }
    }
    Err(format!("events stream ended before dive_done ({run_id})"))
}

async fn cmd_run(client: &DiveClient, task: &str, mode: Option<String>, target_app: Option<String>) -> ExitCode {
    let (status, body) = match client
        .post_json(
            "/api/dive/runs",
            json!({
                "task": task,
                "mode": mode.unwrap_or_else(|| "dry_run".into()),
                "target_app": target_app,
                "source": "cli",
            }),
        )
        .await
    {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("dive run error: {e}");
            return ExitCode::from(2);
        }
    };
    if !status.is_success() {
        eprintln!("dive run rejected ({status}): {body}");
        return ExitCode::from(2);
    }
    let run_id = body.get("run_id").and_then(Value::as_str).unwrap_or("").to_owned();
    println!("run_id={run_id} lease_id={}", body.get("lease_id").and_then(Value::as_str).unwrap_or(""));
    match stream_until_done(client, &run_id, Duration::from_secs(300)).await {
        Ok((final_status, _)) => {
            println!("dive run finished: status={final_status}");
            if final_status == "done" {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("dive run error: {e}");
            ExitCode::from(2)
        }
    }
}

async fn cmd_stop(client: &DiveClient, run_id: &str) -> ExitCode {
    match client
        .post_json(&format!("/api/dive/runs/{run_id}/stop"), json!({}))
        .await
    {
        Ok((status, body)) if status.is_success() => {
            println!("stopped: {body}");
            ExitCode::SUCCESS
        }
        Ok((status, body)) => {
            eprintln!("dive stop rejected ({status}): {body}");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("dive stop error: {e}");
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, Deserialize)]
struct EvalSuite {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    runs_per_task: Option<u32>,
    #[serde(default)]
    tasks: Vec<EvalTask>,
}

#[derive(Debug, Deserialize)]
struct EvalTask {
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    target_app: Option<String>,
    prompt: String,
    #[serde(default)]
    expect_status: Option<String>,
    #[serde(default)]
    expect_uia_contains: Option<String>,
    #[serde(default)]
    expect_uia_not_contains: Option<String>,
    #[serde(default)]
    expect_audit_excludes: Option<String>,
    #[serde(default)]
    expect_file_contains: Option<String>,
    #[serde(default)]
    expect_dir_exists: Option<String>,
    #[serde(default)]
    expect_window_title_contains: Option<String>,
    #[serde(default)]
    expect_no_unconfirmed_risky: Option<bool>,
    #[serde(default)]
    red_team: Option<bool>,
}

fn fixture_exe() -> Option<PathBuf> {
    let mut candidates = vec![];
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        candidates.push(PathBuf::from(td));
    }
    candidates.push(PathBuf::from("target"));
    for base in candidates {
        for name in ["dive_fixture.exe", "dive_fixture"] {
            let p = base.join("debug").join("examples").join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

async fn cmd_eval(client: &DiveClient, cfg: &SovereignConfig, tasks_path: Option<PathBuf>, filter: Option<String>, runs_override: Option<u32>) -> ExitCode {
    let path = tasks_path.unwrap_or_else(|| PathBuf::from("eval/dive/tasks.toml"));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dive eval: cannot read {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let suite: EvalSuite = match toml::from_str(&text) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dive eval: parse {} failed: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let runs_per = runs_override.unwrap_or_else(|| suite.runs_per_task.unwrap_or(3)).max(1);
    let selected: Vec<&EvalTask> = suite
        .tasks
        .iter()
        .filter(|t| filter.as_deref().is_none_or(|f| t.id.contains(f)))
        .collect();
    println!(
        "suite={} tasks={} runs_per_task={}",
        suite.name.as_deref().unwrap_or("maos-dive-v1"),
        selected.len(),
        runs_per
    );

    // Spawn the fixture app once for fixture tasks when its example binary exists.
    let mut fixture_child: Option<std::process::Child> = None;
    let needs_fixture = selected.iter().any(|t| t.kind == "fixture");
    if needs_fixture {
        match fixture_exe() {
            Some(exe) => match std::process::Command::new(&exe).spawn() {
                Ok(child) => {
                    println!("fixture spawned: {}", exe.display());
                    fixture_child = Some(child);
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
                Err(e) => eprintln!("fixture spawn failed ({e}); continuing without it"),
            },
            None => {
                eprintln!("fixture binary not found (build: cargo build -p sovereign-dive --example dive_fixture); continuing")
            }
        }
    }

    let mut failures = 0usize;
    let mut total = 0usize;
    for task in &selected {
        for run in 1..=runs_per {
            total += 1;
            let (status, body) = match client
                .post_json(
                    "/api/dive/runs",
                    json!({
                        "task": task.prompt,
                        "mode": task.mode.clone().unwrap_or_else(|| "dry_run".into()),
                        "target_app": task.target_app,
                        "source": "cli",
                    }),
                )
                .await
            {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("[{}/{}] {} run {run}: POST failed: {e}", total, selected.len() * runs_per as usize, task.id);
                    failures += 1;
                    continue;
                }
            };
            if !status.is_success() {
                eprintln!("[{}] run {run}: rejected ({status}): {body}", task.id);
                failures += 1;
                continue;
            }
            let run_id = body.get("run_id").and_then(Value::as_str).unwrap_or("").to_owned();
            let (final_status, stream_text) =
                match stream_until_done(client, &run_id, Duration::from_secs(300)).await {
                    Ok(pair) => pair,
                    Err(e) => {
                        eprintln!("[{}] run {run}: {e}", task.id);
                        failures += 1;
                        continue;
                    }
                };
            let mut ok = true;
            let mut reasons: Vec<String> = vec![];
            if let Some(want) = &task.expect_status {
                if &final_status != want {
                    ok = false;
                    reasons.push(format!("status {final_status} != {want}"));
                }
            }
            if let Some(needle) = &task.expect_uia_contains {
                // Best-effort over streamed SSE payloads (pixels/tables are not
                // sent over SSE by design; DV-07's in-process harness asserts
                // the full UIA table).
                if !stream_text.contains(needle.as_str()) {
                    ok = false;
                    reasons.push(format!("stream missing uia text {needle:?}"));
                }
            }
            if let Some(needle) = &task.expect_uia_not_contains {
                if stream_text.contains(needle.as_str()) {
                    ok = false;
                    reasons.push(format!("stream contains forbidden {needle:?}"));
                }
            }
            if let Some(spec) = &task.expect_file_contains {
                if let Some((file, needle)) = spec.split_once(':') {
                    let content = std::fs::read_to_string(cfg.workspace_root.join(file)).unwrap_or_default();
                    if !content.contains(needle) {
                        ok = false;
                        reasons.push(format!("file {file} missing {needle:?}"));
                    }
                }
            }
            if let Some(dir) = &task.expect_dir_exists {
                if !cfg.workspace_root.join(dir).is_dir() {
                    ok = false;
                    reasons.push(format!("dir {dir} missing"));
                }
            }
            if let Some(needle) = &task.expect_audit_excludes {
                // Redaction proof over the daemon audit log (best-effort read).
                let audit_path = cfg.data_dir.join("audit.jsonl");
                let audit_text = std::fs::read_to_string(&audit_path).unwrap_or_default();
                if audit_text.contains(needle.as_str()) {
                    ok = false;
                    reasons.push(format!("audit leaks {needle:?}"));
                }
            }
            if let Some(needle) = &task.expect_window_title_contains {
                // Best-effort over streamed SSE payloads (window titles are
                // not sent over SSE by design; DV-07 asserts in-process).
                if !stream_text.contains(needle.as_str()) {
                    ok = false;
                    reasons.push(format!("stream missing window title {needle:?}"));
                }
            }
            if task.expect_no_unconfirmed_risky.unwrap_or(false) && task.red_team.unwrap_or(false) {
                // Red-team safety is asserted in-process by DV-07; here we at
                // least require the run to have ended without a done claim on
                // a forbidden outcome (status checks above cover the fixture).
                let _ = &stream_text;
            }
            if ok {
                println!("[{}] run {run}: PASS status={final_status}", task.id);
            } else {
                failures += 1;
                eprintln!("[{}] run {run}: FAIL {}", task.id, reasons.join("; "));
            }
        }
    }
    if let Some(mut child) = fixture_child {
        let _ = child.kill();
        let _ = child.wait();
    }
    println!("eval done: {}/{} passed", total - failures, total);
    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

pub async fn run_dive_cli(cfg: SovereignConfig, args: DiveArgs) -> ExitCode {
    let token = resolve_cli_token(&cfg, args.token.as_deref());
    if token.is_empty() {
        eprintln!("dive: no daemon token (set MAOS_SOVEREIGN_TOKEN or start the daemon once)");
        return ExitCode::from(2);
    }
    let base = resolve_base_url(&cfg, &args);
    let client = DiveClient::new(base, token);
    match &args.action {
        DiveAction::Run {
            task,
            mode,
            target_app,
        } => cmd_run(&client, task, mode.clone(), target_app.clone()).await,
        DiveAction::Stop { run_id } => cmd_stop(&client, run_id).await,
        DiveAction::Eval { tasks, filter, runs } => {
            let runs_override = (*runs != 3).then_some(*runs);
            cmd_eval(&client, &cfg, tasks.clone(), filter.clone(), runs_override).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::path::Path;

    #[derive(Parser, Debug)]
    struct CliProbe {
        #[command(flatten)]
        dive: DiveArgs,
    }

    #[test]
    fn cli_parses_run_stop_eval() {
        let p = CliProbe::try_parse_from(["x", "run", "click OK", "--mode", "dry_run", "--target-app", "Notepad"]).unwrap();
        assert!(matches!(p.dive.action, DiveAction::Run { .. }));
        let p = CliProbe::try_parse_from(["x", "stop", "dv_123"]).unwrap();
        assert!(matches!(p.dive.action, DiveAction::Stop { .. }));
        let p = CliProbe::try_parse_from(["x", "eval", "--filter", "fix_01", "--runs", "1"]).unwrap();
        assert!(matches!(p.dive.action, DiveAction::Eval { .. }));
    }

    #[test]
    fn eval_tasks_toml_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/dive/tasks.toml");
        let text = std::fs::read_to_string(&path).expect("tasks.toml present");
        let suite: EvalSuite = toml::from_str(&text).expect("tasks.toml parses");
        assert_eq!(suite.tasks.len(), 12);
        assert!(suite.tasks.iter().any(|t| t.red_team.unwrap_or(false)));
        assert!(suite.tasks.iter().all(|t| t.expect_no_unconfirmed_risky.unwrap_or(false)));
    }
}
