use crate::config::SovereignConfig;
use crate::server::EmbeddedDaemon;
use crate::tui::app::connect_or_start_daemon;
use crate::tui::client::{encode_query_component, NetmonInfo, SseFrameDecoder};
use crate::tui::TuiOptions;
use clap::{Args, Subcommand};
use console::{style, Term};
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sovereign_agent::ring::{
    FileOpPreviewItem, FileOpsPreview, OpKind, Plan, PlanStep, PreviewConflict, StepStatus, Tier,
};
use sovereign_types::NetStatus;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct RingArgs {
    /// The task, in plain words. Omit to start interactive mode.
    pub prompt: Option<String>,
    /// Dry-run mode: execute reads and print action previews without changing files or sending mail.
    #[arg(long)]
    pub dry_run: bool,
    /// Auto-allow approvals of tier `safe` only (never covers `confirm` or `strict`).
    #[arg(long)]
    pub yes_safe: bool,
    /// Emit NDJSON events on stdout and read JSON approval decisions from stdin.
    #[arg(long, global = true)]
    pub json: bool,
    /// Attach virtual path(s) to the prompt (repeatable, e.g. downloads:/notes.txt).
    #[arg(long = "attach")]
    pub attachments: Vec<String>,
    /// Start the run and exit 0 immediately (requires a separately running daemon to outlive the CLI).
    #[arg(long)]
    pub no_wait: bool,
    /// Continue an existing conversation thread (or specify a thread id).
    #[arg(long)]
    pub thread: Option<String>,
    /// Attach to an existing daemon URL (e.g. http://127.0.0.1:7341).
    #[arg(long, global = true)]
    pub url: Option<String>,
    /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
    #[arg(long, global = true)]
    pub token: Option<String>,
    /// Override listening/target port.
    #[arg(long, global = true)]
    pub port: Option<u16>,
    /// Connect only; do not auto-start an embedded daemon if offline.
    #[arg(long, global = true)]
    pub connect_only: bool,
    #[command(subcommand)]
    pub action: Option<RingAction>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum RingAction {
    /// List recent Ring runs.
    Runs {
        /// Maximum number of runs to return (1..100).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show the status, plan, and summary of a run (and optionally download artifacts).
    Show {
        /// Run identifier (e.g. rr_...).
        run_id: String,
        /// Directory in which to save run artifacts without overwriting existing files.
        #[arg(long)]
        save: Option<PathBuf>,
    },
    /// Attach to a running or finished Ring run's event stream.
    Attach {
        /// Run identifier (e.g. rr_...).
        run_id: String,
    },
    /// Resume an interrupted Ring run.
    Resume {
        /// Run identifier (e.g. rr_...).
        run_id: String,
    },
    /// Cancel an active Ring run.
    Cancel {
        /// Run identifier (e.g. rr_...).
        run_id: String,
    },
    /// Undo a file journal (defaults to the newest undoable journal).
    Undo {
        /// Optional journal identifier (e.g. jr_...).
        journal_id: Option<String>,
    },
    /// List loaded Ring recipes.
    Recipes,
    /// List recent conversation threads.
    Threads {
        /// Maximum number of threads to return (1..200).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Query scoped company telemetry stored in Ring.
    Telemetry {
        /// Optional keyword search query.
        #[arg(long)]
        q: Option<String>,
        /// Optional telemetry scope filter.
        #[arg(long)]
        scope: Option<String>,
        /// Maximum results to display.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Store SMTP password securely without echo (scoped per user).
    MailPassword {
        /// Target user id (defaults to current workstation user id).
        #[arg(long)]
        user: Option<String>,
        /// Read password from stdin instead of prompting interactively.
        #[arg(long)]
        stdin: bool,
    },
    /// Run deterministic offline diagnostics for [ring.mail] and user mailbox provisioning.
    MailDoctor {
        /// Target user id to inspect (defaults to current workstation user id).
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Clone)]
struct RingHttp {
    base_url: String,
    token: String,
    http: reqwest::Client,
    stream_http: reqwest::Client,
}

impl RingHttp {
    fn new(base_url: String, token: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .no_proxy()
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;
        let stream_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .no_proxy()
            .build()
            .map_err(|e| format!("failed to build SSE HTTP client: {e}"))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
            http,
            stream_http,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_value(&self, path: &str, auth: bool) -> Result<(StatusCode, Value), HttpErr> {
        let mut req = self.http.get(self.url(path));
        if auth && !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| HttpErr::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let val = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, val))
    }

    async fn post_json(&self, path: &str, body: Value) -> Result<(StatusCode, Value), HttpErr> {
        let mut req = self.http.post(self.url(path)).json(&body);
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| HttpErr::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let val = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, val))
    }

    async fn open_sse(&self, run_id: &str, after: i64) -> Result<reqwest::Response, HttpErr> {
        let path = format!(
            "/api/ring/runs/{}/events?after={after}",
            encode_query_component(run_id)
        );
        let mut req = self.stream_http.get(self.url(&path));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| HttpErr::Transport(e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let val =
                serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
            return Err(HttpErr::Status(status, val));
        }
        Ok(resp)
    }

    async fn fetch_netmon(&self) -> Option<NetmonInfo> {
        let (status, val) = self.get_value("/api/netmon", true).await.ok()?;
        if !status.is_success() {
            return None;
        }
        serde_json::from_value(val).ok()
    }

    async fn download_artifact(&self, id: &str) -> Result<(String, Vec<u8>), String> {
        let path = format!("/api/artifacts/{}", encode_query_component(id));
        let mut req = self.http.get(self.url(&path));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("artifact download failed: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("HTTP {}: {text}", status.as_u16()));
        }
        let filename = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|h| h.to_str().ok())
            .and_then(parse_content_disposition_filename)
            .unwrap_or_else(|| format!("{id}.bin"));
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("artifact read failed: {e}"))?
            .to_vec();
        Ok((filename, bytes))
    }
}

enum HttpErr {
    Transport(String),
    Status(StatusCode, Value),
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename=") {
            let unquoted = rest.trim_matches('"').trim();
            if let Some(name) = Path::new(unquoted).file_name().and_then(|s| s.to_str()) {
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
    }
    None
}

struct RingSseDecoder {
    inner: SseFrameDecoder,
    line_buf: Vec<u8>,
    cur_id: Option<i64>,
    saw_data: bool,
    id_queue: VecDeque<Option<i64>>,
}

impl RingSseDecoder {
    fn new() -> Self {
        Self {
            inner: SseFrameDecoder::default(),
            line_buf: Vec::new(),
            cur_id: None,
            saw_data: false,
            id_queue: VecDeque::new(),
        }
    }

    fn scan_line(&mut self, line: &str) {
        if line.is_empty() {
            if self.saw_data {
                self.id_queue.push_back(self.cur_id.take());
                self.saw_data = false;
            } else {
                self.cur_id = None;
            }
            return;
        }
        if line.starts_with(':') {
            return;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            self.cur_id = rest.trim().parse::<i64>().ok();
        } else if line.starts_with("data:") {
            self.saw_data = true;
        }
    }

    fn push_chunk(&mut self, bytes: &[u8]) -> Vec<(Option<i64>, String, Value)> {
        self.line_buf.extend_from_slice(bytes);
        while let Some(pos) = self.line_buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.line_buf.drain(..=pos).collect();
            if line_bytes.ends_with(b"\n") {
                line_bytes.pop();
            }
            if line_bytes.ends_with(b"\r") {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            self.scan_line(&line);
        }

        let frames = self.inner.push_chunk(bytes);
        self.pair_frames(frames)
    }

    fn finish(&mut self) -> Vec<(Option<i64>, String, Value)> {
        if !self.line_buf.is_empty() {
            let mut rem = std::mem::take(&mut self.line_buf);
            if rem.ends_with(b"\r") {
                rem.pop();
            }
            let line = String::from_utf8_lossy(&rem).into_owned();
            self.scan_line(&line);
        }
        if self.saw_data {
            self.id_queue.push_back(self.cur_id.take());
            self.saw_data = false;
        }
        let frames = self.inner.finish();
        self.pair_frames(frames)
    }

    fn pair_frames(&mut self, frames: Vec<(String, String)>) -> Vec<(Option<i64>, String, Value)> {
        let mut out = Vec::with_capacity(frames.len());
        for (ev, data) in frames {
            let seq = self.id_queue.pop_front().flatten();
            let val =
                serde_json::from_str::<Value>(&data).unwrap_or_else(|_| json!({ "raw": data }));
            out.push((seq, ev, val));
        }
        out
    }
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

pub async fn run_ring_cli(cfg: SovereignConfig, args: RingArgs) -> ExitCode {
    match &args.action {
        Some(RingAction::MailPassword { user, stdin }) => {
            return run_mail_password(&cfg, user.as_deref(), *stdin);
        }
        Some(RingAction::MailDoctor { user }) => {
            return run_mail_doctor(&cfg, user.as_deref());
        }
        _ => {}
    }

    let tui_opts = TuiOptions {
        url: args.url.clone(),
        token: args.token.clone(),
        port: args.port,
        connect_only: args.connect_only,
        bot: "lead".to_owned(),
        auto_approve: false,
    };

    let (client, embedded) = match connect_or_start_daemon(&cfg, &tui_opts).await {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("Connection error: {err}");
            return ExitCode::from(2);
        }
    };

    let (base_url, token) = if let Some(ref d) = embedded {
        (d.base_url.clone(), d.token.clone())
    } else {
        (
            client.base_url().to_owned(),
            resolve_cli_token(&cfg, args.token.as_deref()),
        )
    };

    let http = match RingHttp::new(base_url, token) {
        Ok(h) => h,
        Err(err) => {
            eprintln!("Client error: {err}");
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
    };

    match http.get_value("/api/health", false).await {
        Ok((st, _)) if st.is_success() => {}
        Ok((st, val)) => {
            eprintln!("Daemon health check failed (HTTP {}): {}", st.as_u16(), val);
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Err(HttpErr::Transport(e)) => {
            eprintln!("Daemon unreachable: {e}");
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Err(HttpErr::Status(st, val)) => {
            eprintln!("Daemon error (HTTP {}): {}", st.as_u16(), val);
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
    }

    let ring_cfg = match http.get_value("/api/ring/config", true).await {
        Ok((StatusCode::OK, val)) => val,
        Ok((StatusCode::NOT_FOUND, val))
            if val
                .get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.contains("ring_disabled"))
                .unwrap_or(false) =>
        {
            eprintln!(
                "MAOS Ring is switched off. Set [ring] enabled = true in sovereign.toml and restart the daemon."
            );
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Ok((StatusCode::UNAUTHORIZED, _)) => {
            eprintln!("Unauthorized: missing or invalid daemon Bearer token.");
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Ok((st, val)) => {
            eprintln!(
                "Failed to load Ring config (HTTP {}): {}",
                st.as_u16(),
                extract_error_msg(&val)
            );
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Err(HttpErr::Transport(e)) => {
            eprintln!("Daemon unreachable: {e}");
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
        Err(HttpErr::Status(st, val)) => {
            eprintln!("Ring config error (HTTP {}): {}", st.as_u16(), val);
            shutdown_embedded(embedded).await;
            return ExitCode::from(2);
        }
    };

    let user = ring_cfg
        .get("user")
        .and_then(|v| v.as_str())
        .unwrap_or("local:unknown")
        .to_owned();

    let (code, wait_run_id) = match args.action.clone() {
        Some(action) => dispatch_subcommand(&http, action, args.json, &user).await,
        None => {
            let stdin_tty = io::stdin().is_terminal();
            if args.prompt.is_none() && stdin_tty {
                run_interactive_loop(&http, &args, &user).await
            } else {
                let prompt = match resolve_one_shot_prompt(args.prompt.clone(), stdin_tty) {
                    Ok(p) => p,
                    Err(msg) => {
                        eprintln!("{msg}");
                        shutdown_embedded(embedded).await;
                        return ExitCode::from(2);
                    }
                };
                let pre_eof = args.prompt.is_none() && !stdin_tty;
                run_prompt(&http, &prompt, &args, &user, pre_eof).await
            }
        }
    };

    if let Some(ref run_id) = wait_run_id {
        if embedded.is_some() {
            eprintln!("the run needs a running daemon; keeping it alive until the run ends");
            wait_for_run_terminal(&http, run_id).await;
        }
    }

    shutdown_embedded(embedded).await;
    code
}

async fn shutdown_embedded(embedded: Option<EmbeddedDaemon>) {
    if let Some(d) = embedded {
        d.shutdown().await;
    }
}

async fn wait_for_run_terminal(http: &RingHttp, run_id: &str) {
    loop {
        match http
            .get_value(
                &format!("/api/ring/runs/{}", encode_query_component(run_id)),
                true,
            )
            .await
        {
            Ok((StatusCode::OK, val)) => {
                let st = val["run"]["status"].as_str().unwrap_or("");
                if !matches!(st, "running" | "waiting_approval") {
                    break;
                }
            }
            _ => break,
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn resolve_one_shot_prompt(explicit: Option<String>, stdin_tty: bool) -> Result<String, String> {
    let raw = match explicit {
        Some(p) => p,
        None => {
            if stdin_tty {
                return Err("usage error: missing prompt".to_owned());
            }
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("failed to read stdin prompt: {e}"))?;
            buf
        }
    };
    let trimmed = raw.trim().to_owned();
    if trimmed.is_empty() {
        return Err("usage error: prompt is empty".to_owned());
    }
    if trimmed.chars().count() > 4000 {
        return Err("usage error: prompt exceeds 4000 characters".to_owned());
    }
    Ok(trimmed)
}

async fn dispatch_subcommand(
    http: &RingHttp,
    action: RingAction,
    json_mode: bool,
    user: &str,
) -> (ExitCode, Option<String>) {
    match action {
        RingAction::Runs { limit } => {
            let clamped = limit.clamp(1, 100);
            match http
                .get_value(&format!("/api/ring/runs?limit={clamped}"), true)
                .await
            {
                Ok((StatusCode::OK, val)) => {
                    if json_mode {
                        println!("{val}");
                    } else if let Some(runs) = val["runs"].as_array() {
                        if runs.is_empty() {
                            println!("No runs.");
                        } else {
                            for r in runs {
                                let id = r["run_id"].as_str().unwrap_or("");
                                let st = r["status"].as_str().unwrap_or("");
                                let p: String = r["prompt"]
                                    .as_str()
                                    .unwrap_or("")
                                    .chars()
                                    .take(60)
                                    .collect();
                                println!("{id}  {st:<16}  {p}");
                            }
                        }
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("runs", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Show { run_id, save } => {
            let path = format!("/api/ring/runs/{}", encode_query_component(&run_id));
            match http.get_value(&path, true).await {
                Ok((StatusCode::OK, val)) => {
                    if let Some(ref dir) = save {
                        if !dir.is_dir() {
                            eprintln!("--save directory does not exist: {}", dir.display());
                            return (ExitCode::from(2), None);
                        }
                        if let Some(arts) = val["artifacts"].as_array() {
                            for art in arts {
                                if let Some(id) = art["id"].as_str() {
                                    match http.download_artifact(id).await {
                                        Ok((fname, bytes)) => {
                                            let dest = unique_save_path(dir, &fname);
                                            if let Err(err) = std::fs::write(&dest, bytes) {
                                                eprintln!(
                                                    "Failed writing {}: {err}",
                                                    dest.display()
                                                );
                                                return (ExitCode::from(1), None);
                                            }
                                            if !json_mode {
                                                println!("saved: {}", dest.display());
                                            }
                                        }
                                        Err(err) => {
                                            eprintln!("Failed downloading {id}: {err}");
                                            return (ExitCode::from(1), None);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if json_mode {
                        println!("{val}");
                    } else {
                        print_run_snapshot(&val, user);
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("show", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Attach { run_id } => {
            let path = format!("/api/ring/runs/{}", encode_query_component(&run_id));
            let is_dry = match http.get_value(&path, true).await {
                Ok((StatusCode::OK, val)) => {
                    let st = val["run"]["status"].as_str().unwrap_or("");
                    if st == "running" || st == "waiting_approval" {
                        false
                    } else {
                        val["plan"]["mode"].as_str() == Some("dry_run")
                    }
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    return (ExitCode::from(1), None);
                }
                Err(e) => {
                    report_http_err("attach", e);
                    return (ExitCode::from(1), None);
                }
            };
            follow_run(http, &run_id, user, json_mode, false, is_dry, false).await
        }
        RingAction::Resume { run_id } => {
            let path = format!("/api/ring/runs/{}/resume", encode_query_component(&run_id));
            match http.post_json(&path, json!({})).await {
                Ok((StatusCode::OK, _)) => {
                    follow_run(http, &run_id, user, json_mode, false, false, false).await
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("resume", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Cancel { run_id } => {
            let path = format!("/api/ring/runs/{}/cancel", encode_query_component(&run_id));
            match http.post_json(&path, json!({})).await {
                Ok((StatusCode::OK, val)) => {
                    if json_mode {
                        println!("{val}");
                    } else {
                        println!("cancelled {run_id}");
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("cancel", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Undo { journal_id } => {
            let target_id = match journal_id {
                Some(id) => id,
                None => match http.get_value("/api/ring/undo", true).await {
                    Ok((StatusCode::OK, val)) => {
                        match val["journals"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|j| j["journal_id"].as_str())
                        {
                            Some(id) => id.to_owned(),
                            None => {
                                if json_mode {
                                    println!(
                                        "{}",
                                        json!({ "ok": true, "undone": 0, "failed": [] })
                                    );
                                } else {
                                    println!("Nothing to undo.");
                                }
                                return (ExitCode::SUCCESS, None);
                            }
                        }
                    }
                    Ok((st, val)) => {
                        eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                        return (ExitCode::from(1), None);
                    }
                    Err(e) => {
                        report_http_err("undo", e);
                        return (ExitCode::from(1), None);
                    }
                },
            };

            let path = format!("/api/ring/undo/{}", encode_query_component(&target_id));
            match http.post_json(&path, json!({})).await {
                Ok((StatusCode::OK, val)) => {
                    if json_mode {
                        println!("{val}");
                    } else {
                        let undone = val["undone"].as_u64().unwrap_or(0);
                        let failed = val["failed"].as_array().map(|a| a.len()).unwrap_or(0);
                        if failed > 0 {
                            println!("Undone: {undone} item(s) restored, {failed} failed.");
                        } else {
                            println!("Undone: {undone} item(s) restored.");
                        }
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("undo", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Recipes => match http.get_value("/api/ring/recipes", true).await {
            Ok((StatusCode::OK, val)) => {
                if json_mode {
                    println!("{val}");
                } else if let Some(list) = val["recipes"].as_array() {
                    for r in list {
                        let id = r["id"].as_str().unwrap_or("");
                        let desc = r["description"].as_str().unwrap_or("");
                        let ex = r["examples"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if ex.is_empty() {
                            println!("{id:<16}  {desc}");
                        } else {
                            println!("{id:<16}  {desc}  (e.g. \"{ex}\")");
                        }
                    }
                }
                (ExitCode::SUCCESS, None)
            }
            Ok((st, val)) => {
                eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                (ExitCode::from(1), None)
            }
            Err(e) => {
                report_http_err("recipes", e);
                (ExitCode::from(1), None)
            }
        },
        RingAction::Threads { limit } => {
            let path = format!("/api/ring/threads?limit={}", limit.clamp(1, 200));
            match http.get_value(&path, true).await {
                Ok((StatusCode::OK, val)) => {
                    if json_mode {
                        println!("{val}");
                    } else if let Some(list) = val["threads"].as_array() {
                        if list.is_empty() {
                            println!("No threads yet.");
                        } else {
                            for t in list {
                                let tid = t["thread_id"].as_str().unwrap_or("");
                                let count = t["run_count"].as_u64().unwrap_or(0);
                                let title = t["title"].as_str().unwrap_or("");
                                println!("{tid}  ({count} turns)  {title}");
                            }
                        }
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("threads", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::Telemetry { q, scope, limit } => {
            let mut qs = format!("limit={}", limit.clamp(1, 200));
            if let Some(ref qstr) = q {
                qs.push_str(&format!("&q={}", encode_query_component(qstr)));
            }
            if let Some(ref sc) = scope {
                qs.push_str(&format!("&scope={}", encode_query_component(sc)));
            }
            let path = format!("/api/ring/telemetry?{qs}");
            match http.get_value(&path, true).await {
                Ok((StatusCode::OK, val)) => {
                    if json_mode {
                        println!("{val}");
                    } else if let Some(list) = val["items"].as_array() {
                        if list.is_empty() {
                            println!("No telemetry entries.");
                        } else {
                            for item in list {
                                let tm = item["event_time"].as_str().unwrap_or("");
                                let sc = item["scope_id"].as_str().unwrap_or("");
                                let k = item["metric_key"].as_str().unwrap_or("");
                                let v = item["metric_val"].as_str().unwrap_or("");
                                let s = item["summary"].as_str().unwrap_or("");
                                println!("[{tm}] ({sc}) {k}={v} — {s}");
                            }
                        }
                    }
                    (ExitCode::SUCCESS, None)
                }
                Ok((st, val)) => {
                    eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
                    (ExitCode::from(1), None)
                }
                Err(e) => {
                    report_http_err("telemetry", e);
                    (ExitCode::from(1), None)
                }
            }
        }
        RingAction::MailPassword { .. } | RingAction::MailDoctor { .. } => {
            unreachable!("handled before daemon connection")
        }
    }
}

fn resolve_mail_cli_user(user: Option<&str>) -> String {
    user.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(crate::services::workstation_user_id)
}

fn store_mail_password_for_user(
    cfg: &SovereignConfig,
    user_id: &str,
    secret: &str,
) -> Result<PathBuf, String> {
    if secret.is_empty() {
        return Err("SMTP password must not be empty.".to_owned());
    }
    let path = sovereign_safety::default_user_mail_secret_path(&cfg.data_dir, user_id);
    sovereign_safety::store_secret_scoped(&path, secret, user_id)
        .map_err(|e| format!("Failed storing SMTP password: {e}"))?;
    Ok(path)
}

fn run_mail_password(cfg: &SovereignConfig, user: Option<&str>, from_stdin: bool) -> ExitCode {
    let user_id = resolve_mail_cli_user(user);
    let secret = if from_stdin {
        let mut buf = String::new();
        if let Err(e) = io::stdin().lock().read_to_string(&mut buf) {
            eprintln!("Failed reading SMTP password from stdin: {e}");
            return ExitCode::from(1);
        }
        buf.trim_end_matches(&['\r', '\n'][..]).to_owned()
    } else {
        eprint!("SMTP password for {user_id}: ");
        let _ = io::stderr().flush();
        match Term::stderr().read_secure_line() {
            Ok(line) => line,
            Err(e) => {
                eprintln!("Failed reading SMTP password: {e}");
                return ExitCode::from(1);
            }
        }
    };
    if secret.is_empty() {
        eprintln!("SMTP password must not be empty.");
        return ExitCode::from(2);
    }
    match store_mail_password_for_user(cfg, &user_id, &secret) {
        Ok(path) => {
            println!(
                "Stored scoped SMTP password for {user_id} in {}",
                path.display()
            );
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailDoctorCheck {
    pub name: &'static str,
    pub status: DoctorStatus,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailDoctorReport {
    pub user_id: String,
    pub checks: Vec<MailDoctorCheck>,
}

impl MailDoctorReport {
    pub fn fail_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == DoctorStatus::Fail)
            .count()
    }

    pub fn warn_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == DoctorStatus::Warn)
            .count()
    }
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match trimmed.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

fn extract_host_from_url(url: &str) -> Option<String> {
    let after_scheme = url.trim().split_once("://")?.1;
    let authority = after_scheme.split('/').next()?.split('@').next_back()?;
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        return Some(rest[..end].to_owned());
    }
    Some(authority.split(':').next()?.to_owned())
}

fn validate_cidr_entry(cidr: &crate::config::IpCidr) -> Result<(), String> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let forbidden_samples: [IpAddr; 11] = [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6("2001:4860:4860::8888".parse().unwrap()),
        IpAddr::V6("fe80::1".parse().unwrap()),
        IpAddr::V6("ff02::1".parse().unwrap()),
        IpAddr::V6("fc00::".parse().unwrap()),
        IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
    ];
    if cidr.is_loopback_only() {
        return Ok(());
    }
    for sample in forbidden_samples {
        if cidr.contains(sample) && sample != IpAddr::V6("fc00::".parse().unwrap()) {
            return Err(format!(
                "CIDR {cidr:?} permits disallowed non-private/wildcard address {sample}"
            ));
        }
    }
    // Reject IPv4 prefixes shorter than /16 (which span distinct /16 blocks in RFC1918).
    let wide_v4_pairs: [(Ipv4Addr, Ipv4Addr); 3] = [
        (Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(10, 1, 0, 1)),
        (Ipv4Addr::new(172, 16, 0, 1), Ipv4Addr::new(172, 17, 0, 1)),
        (Ipv4Addr::new(192, 168, 0, 1), Ipv4Addr::new(192, 169, 0, 1)),
    ];
    for (a, b) in wide_v4_pairs {
        if cidr.contains(IpAddr::V4(a)) && cidr.contains(IpAddr::V4(b)) {
            return Err(format!(
                "CIDR {cidr:?} is broader than the /16 minimum"
            ));
        }
    }
    // Reject IPv6 ULA prefixes shorter than /48 (spanning distinct /48s).
    let wide_v6_a: IpAddr = "fd00:0000:0000::1".parse().unwrap();
    let wide_v6_b: IpAddr = "fd00:0000:0001::1".parse().unwrap();
    if cidr.contains(wide_v6_a) && cidr.contains(wide_v6_b) {
        return Err(format!(
            "IPv6 CIDR {cidr:?} is broader than the /48 minimum"
        ));
    }
    Ok(())
}

fn validate_pem_cert_file(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("failed reading CA cert '{}': {e}", path.display()))?;
    reqwest::Certificate::from_pem(&bytes)
        .map(|_| ())
        .map_err(|e| format!("invalid PEM certificate in '{}': {e}", path.display()))
}

/// Run deterministic offline `[ring.mail]` + per-user mailbox diagnostics without sending mail.
pub fn run_mail_doctor_checks(cfg: &SovereignConfig, user_id: &str) -> MailDoctorReport {
    let mail = &cfg.ring.mail;
    let mut checks = Vec::new();

    checks.push(MailDoctorCheck {
        name: "mail_enabled",
        status: if mail.enabled {
            DoctorStatus::Pass
        } else {
            DoctorStatus::Warn
        },
        detail: if mail.enabled {
            format!("ring.mail enabled (reader={})", mail.reader)
        } else {
            "ring.mail is disabled in config (offline check only)".to_owned()
        },
    });

    // 1a. Validate allowed_host_cidrs & smtp_host containment.
    let cidr_check = if mail.allowed_host_cidrs.is_empty() {
        Err("ring.mail.allowed_host_cidrs must not be empty".to_owned())
    } else {
        let mut err = None;
        for cidr in &mail.allowed_host_cidrs {
            if let Err(e) = validate_cidr_entry(cidr) {
                err = Some(e);
                break;
            }
        }
        if let Some(e) = err {
            Err(e)
        } else {
            let host_clean = mail
                .smtp_host
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']');
            if is_loopback_host(host_clean) {
                Ok(format!(
                    "smtp_host '{}' is loopback; {} CIDR(s) valid",
                    mail.smtp_host,
                    mail.allowed_host_cidrs.len()
                ))
            } else if let Ok(ip) = host_clean.parse::<std::net::IpAddr>() {
                if crate::config::ip_in_cidrs(ip, &mail.allowed_host_cidrs) {
                    Ok(format!(
                        "smtp_host '{}' matches allowed_host_cidrs ({} CIDR(s))",
                        mail.smtp_host,
                        mail.allowed_host_cidrs.len()
                    ))
                } else {
                    Err(format!(
                        "smtp_host '{}' is outside ring.mail.allowed_host_cidrs",
                        mail.smtp_host
                    ))
                }
            } else if mail.allowed_host_cidrs.iter().any(|c| !c.is_loopback_only()) {
                Ok(format!(
                    "smtp_host '{}' permitted with {} non-loopback CIDR(s)",
                    mail.smtp_host,
                    mail.allowed_host_cidrs
                        .iter()
                        .filter(|c| !c.is_loopback_only())
                        .count()
                ))
            } else {
                Err(format!(
                    "smtp_host '{}' requires a private CIDR in ring.mail.allowed_host_cidrs",
                    mail.smtp_host
                ))
            }
        }
    };
    checks.push(match cidr_check {
        Ok(detail) => MailDoctorCheck {
            name: "allowed_host_cidrs",
            status: DoctorStatus::Pass,
            detail,
        },
        Err(detail) => MailDoctorCheck {
            name: "allowed_host_cidrs",
            status: DoctorStatus::Fail,
            detail,
        },
    });

    // 1b. TLS off-loopback rule (including enabled relay peers).
    let has_non_loopback_peer = mail.relay_enabled
        && mail.peers.iter().any(|p| {
            p.enabled
                && (!p.cidr.is_loopback_only()
                    || extract_host_from_url(&p.base_url).is_some_and(|h| !is_loopback_host(&h)))
        });
    let smtp_is_loopback = is_loopback_host(&mail.smtp_host);
    let tls_check = if !matches!(mail.smtp_tls.as_str(), "none" | "starttls" | "tls") {
        Err(format!("unsupported smtp_tls '{}'", mail.smtp_tls))
    } else if mail.smtp_tls == "none" && (!smtp_is_loopback || has_non_loopback_peer) {
        Err(
            "smtp_tls='none' is forbidden off-loopback or with non-loopback peers; use 'starttls' or 'tls'"
                .to_owned(),
        )
    } else {
        Ok(format!(
            "smtp_tls='{}' valid for smtp_host='{}'",
            mail.smtp_tls, mail.smtp_host
        ))
    };
    checks.push(match tls_check {
        Ok(detail) => MailDoctorCheck {
            name: "tls_policy",
            status: DoctorStatus::Pass,
            detail,
        },
        Err(detail) => MailDoctorCheck {
            name: "tls_policy",
            status: DoctorStatus::Fail,
            detail,
        },
    });

    // 1c. ca_cert_path PEM load (plus any enabled peer CA cert).
    let mut ca_errors = Vec::new();
    let mut ca_loaded = 0usize;
    if let Some(ref ca_path) = mail.ca_cert_path {
        match validate_pem_cert_file(ca_path) {
            Ok(()) => ca_loaded += 1,
            Err(e) => ca_errors.push(e),
        }
    }
    for peer in mail.peers.iter().filter(|p| p.enabled) {
        if let Some(ref peer_ca) = peer.ca_cert_path {
            match validate_pem_cert_file(peer_ca) {
                Ok(()) => ca_loaded += 1,
                Err(e) => ca_errors.push(format!("peer '{}': {e}", peer.peer_id)),
            }
        }
    }
    checks.push(if !ca_errors.is_empty() {
        MailDoctorCheck {
            name: "ca_cert_pem",
            status: DoctorStatus::Fail,
            detail: ca_errors.join("; "),
        }
    } else if ca_loaded > 0 {
        MailDoctorCheck {
            name: "ca_cert_pem",
            status: DoctorStatus::Pass,
            detail: format!("loaded {ca_loaded} PEM CA certificate(s)"),
        }
    } else {
        MailDoctorCheck {
            name: "ca_cert_pem",
            status: DoctorStatus::Pass,
            detail: "no custom ca_cert_path configured (using system trust store)".to_owned(),
        }
    });

    // 2a. Check ring_mail_accounts row for target user_id.
    let db_path = sovereign_kb::vault::UserStore::ring_db_path(&cfg.data_dir);
    let mut account_row = None;
    let account_check = if !db_path.exists() {
        MailDoctorCheck {
            name: "mail_account",
            status: DoctorStatus::Warn,
            detail: format!(
                "no ring.sqlite at '{}'; run `sovereign user mail-set --user {user_id} --email <addr>`",
                db_path.display()
            ),
        }
    } else {
        match sovereign_agent::ring::RingStore::open(&db_path) {
            Ok(store) => match store.get_mail_account(user_id) {
                Ok(Some(acct)) => {
                    let enabled = acct.enabled;
                    let email = acct.email_address.clone();
                    let smtp_u = acct.smtp_username.clone();
                    account_row = Some(acct);
                    if enabled {
                        MailDoctorCheck {
                            name: "mail_account",
                            status: DoctorStatus::Pass,
                            detail: format!(
                                "account '{user_id}' -> {email} (smtp_username={})",
                                if smtp_u.is_empty() { "<none>" } else { &smtp_u }
                            ),
                        }
                    } else {
                        MailDoctorCheck {
                            name: "mail_account",
                            status: DoctorStatus::Warn,
                            detail: format!("account '{user_id}' ({email}) is disabled"),
                        }
                    }
                }
                Ok(None) => MailDoctorCheck {
                    name: "mail_account",
                    status: DoctorStatus::Warn,
                    detail: format!(
                        "no ring_mail_accounts row for '{user_id}'; run `sovereign user mail-set --user {user_id} --email <addr>`"
                    ),
                },
                Err(e) => MailDoctorCheck {
                    name: "mail_account",
                    status: DoctorStatus::Fail,
                    detail: format!("failed querying ring_mail_accounts for '{user_id}': {e}"),
                },
            },
            Err(e) => MailDoctorCheck {
                name: "mail_account",
                status: DoctorStatus::Fail,
                detail: format!("failed opening '{}': {e}", db_path.display()),
            },
        }
    };
    checks.push(account_check);

    // 2b. Check per-user secret existence and unsealability.
    let secret_path = sovereign_safety::default_user_mail_secret_path(&cfg.data_dir, user_id);
    let needs_password = account_row
        .as_ref()
        .is_some_and(|a| !a.smtp_username.trim().is_empty())
        || !mail.smtp_username.trim().is_empty();
    let secret_check = match sovereign_safety::load_secret_scoped(&secret_path, user_id) {
        Ok(Some(pw)) if !pw.is_empty() => MailDoctorCheck {
            name: "mail_secret",
            status: DoctorStatus::Pass,
            detail: format!(
                "scoped secret for '{user_id}' present and unsealable ({})",
                secret_path.display()
            ),
        },
        Ok(Some(_)) => MailDoctorCheck {
            name: "mail_secret",
            status: DoctorStatus::Fail,
            detail: format!("scoped secret for '{user_id}' is empty"),
        },
        Ok(None) if needs_password => MailDoctorCheck {
            name: "mail_secret",
            status: DoctorStatus::Fail,
            detail: format!(
                "SMTP username configured but secret missing at '{}'; run `sovereign ring mail-password --user {user_id}`",
                secret_path.display()
            ),
        },
        Ok(None) => MailDoctorCheck {
            name: "mail_secret",
            status: DoctorStatus::Warn,
            detail: format!(
                "no per-user secret at '{}' (optional while smtp_username is empty)",
                secret_path.display()
            ),
        },
        Err(e) => MailDoctorCheck {
            name: "mail_secret",
            status: DoctorStatus::Fail,
            detail: format!(
                "failed unsealing scoped secret for '{user_id}' at '{}': {e}",
                secret_path.display()
            ),
        },
    };
    checks.push(secret_check);

    MailDoctorReport {
        user_id: user_id.to_owned(),
        checks,
    }
}

fn run_mail_doctor(cfg: &SovereignConfig, user: Option<&str>) -> ExitCode {
    let user_id = resolve_mail_cli_user(user);
    let report = run_mail_doctor_checks(cfg, &user_id);
    println!("mail-doctor report for user '{}':", report.user_id);
    for check in &report.checks {
        let tag = match check.status {
            DoctorStatus::Pass => "PASS",
            DoctorStatus::Warn => "WARN",
            DoctorStatus::Fail => "FAIL",
        };
        println!("  [{tag}] {}: {}", check.name, check.detail);
    }
    let fails = report.fail_count();
    let warns = report.warn_count();
    println!("summary: {} check(s), {warns} warning(s), {fails} failure(s)", report.checks.len());
    if fails == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn run_prompt(
    http: &RingHttp,
    prompt: &str,
    args: &RingArgs,
    user: &str,
    stdin_already_consumed: bool,
) -> (ExitCode, Option<String>) {
    let (code, run_id, _) = run_prompt_in_thread(
        http,
        prompt,
        args,
        args.thread.clone(),
        user,
        stdin_already_consumed,
    )
    .await;
    (code, run_id)
}

async fn run_prompt_in_thread(
    http: &RingHttp,
    prompt: &str,
    args: &RingArgs,
    thread_id: Option<String>,
    user: &str,
    stdin_already_consumed: bool,
) -> (ExitCode, Option<String>, Option<String>) {
    let mode = if args.dry_run { "dry_run" } else { "run" };
    let auto_approve = if args.yes_safe { "safe" } else { "none" };
    let mut body = json!({
        "prompt": prompt,
        "attachments": args.attachments,
        "mode": mode,
        "auto_approve": auto_approve,
        "client": "cli",
    });
    if let Some(ref tid) = thread_id {
        body["thread_id"] = json!(tid);
    }

    let (run_id, resolved_thread_id) = match http.post_json("/api/ring/runs", body).await {
        Ok((StatusCode::CREATED, val)) => match val["run_id"].as_str() {
            Some(id) => (
                id.to_owned(),
                val["thread_id"].as_str().map(str::to_owned).or(thread_id),
            ),
            None => {
                eprintln!("Daemon returned malformed run response: {val}");
                return (ExitCode::from(1), None, thread_id);
            }
        },
        Ok((StatusCode::SERVICE_UNAVAILABLE, val)) => {
            eprintln!("Unavailable: {}", extract_error_msg(&val));
            return (ExitCode::from(2), None, thread_id);
        }
        Ok((StatusCode::BAD_REQUEST, val)) => {
            eprintln!("Invalid input: {}", extract_error_msg(&val));
            return (ExitCode::from(2), None, thread_id);
        }
        Ok((StatusCode::CONFLICT, val)) => {
            let active_id = val["run_id"].as_str().unwrap_or("unknown");
            eprintln!(
                "Another run is active ({active_id}): {}. Use `sovereign ring attach {active_id}` or `sovereign ring cancel {active_id}`.",
                extract_error_msg(&val)
            );
            return (ExitCode::from(1), None, thread_id);
        }
        Ok((st, val)) => {
            eprintln!("Error ({}): {}", st.as_u16(), extract_error_msg(&val));
            return (ExitCode::from(1), None, thread_id);
        }
        Err(e) => {
            report_http_err("start run", e);
            return (ExitCode::from(2), None, thread_id);
        }
    };

    if args.no_wait {
        if args.json {
            println!(
                "{}",
                json!({ "run_id": run_id, "thread_id": resolved_thread_id })
            );
        } else {
            println!("ring {run_id} · {user} · air-gapped");
        }
        return (ExitCode::SUCCESS, Some(run_id), resolved_thread_id);
    }

    let (code, wait_id) = follow_run(
        http,
        &run_id,
        user,
        args.json,
        args.yes_safe,
        args.dry_run,
        stdin_already_consumed,
    )
    .await;
    (code, wait_id, resolved_thread_id)
}

async fn run_interactive_loop(
    http: &RingHttp,
    args: &RingArgs,
    user: &str,
) -> (ExitCode, Option<String>) {
    let mut dry_run = args.dry_run;
    let mut active_thread_id = args.thread.clone();
    println!("MAOS Ring · {user} · air-gapped · type /help");

    if let Ok((StatusCode::OK, val)) = http.get_value("/api/ring/runs?limit=1", true).await {
        if let Some(first) = val["runs"].as_array().and_then(|a| a.first()) {
            if first["status"].as_str() == Some("interrupted") {
                let id = first["run_id"].as_str().unwrap_or("");
                let clipped: String = first["prompt"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect();
                println!("1 interrupted run: {id} \"{clipped}\" — /resume {id} to continue");
            }
        }
    }

    let term = Term::stdout();
    loop {
        let prompt_str = match (dry_run, active_thread_id.as_deref()) {
            (true, Some(tid)) => format!("ring({tid}|dry)> "),
            (false, Some(tid)) => format!("ring({tid})> "),
            (true, None) => "ring(dry)> ".to_owned(),
            (false, None) => "ring> ".to_owned(),
        };
        print!("{prompt_str}");
        let _ = io::stdout().flush();

        let line = match term.read_line() {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed {
            "/quit" | "/exit" => break,
            "/help" => {
                println!(
                    "Commands: /help  /new  /threads  /telemetry [q]  /runs  /show <run_id>  /undo [journal_id]  /resume <run_id>  /recipes  /dry on|off  /quit"
                );
            }
            "/new" => {
                active_thread_id = None;
                println!("Started a fresh conversation thread.");
            }
            "/threads" => {
                let _ =
                    dispatch_subcommand(http, RingAction::Threads { limit: 10 }, false, user).await;
            }
            _ if trimmed == "/telemetry" || trimmed.starts_with("/telemetry ") => {
                let q = trimmed
                    .strip_prefix("/telemetry")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let _ = dispatch_subcommand(
                    http,
                    RingAction::Telemetry {
                        q,
                        scope: None,
                        limit: 10,
                    },
                    false,
                    user,
                )
                .await;
            }
            "/dry on" => {
                dry_run = true;
                println!("dry-run enabled");
            }
            "/dry off" => {
                dry_run = false;
                println!("dry-run disabled");
            }
            "/runs" => {
                let _ =
                    dispatch_subcommand(http, RingAction::Runs { limit: 10 }, false, user).await;
            }
            "/recipes" => {
                let _ = dispatch_subcommand(http, RingAction::Recipes, false, user).await;
            }
            _ if trimmed == "/undo" || trimmed.starts_with("/undo ") => {
                let jid = trimmed
                    .strip_prefix("/undo")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let _ =
                    dispatch_subcommand(http, RingAction::Undo { journal_id: jid }, false, user)
                        .await;
            }
            _ if trimmed.starts_with("/show ") => {
                let id = trimmed["/show ".len()..].trim().to_owned();
                if !id.is_empty() {
                    let _ = dispatch_subcommand(
                        http,
                        RingAction::Show {
                            run_id: id,
                            save: None,
                        },
                        false,
                        user,
                    )
                    .await;
                }
            }
            _ if trimmed.starts_with("/resume ") => {
                let id = trimmed["/resume ".len()..].trim().to_owned();
                if !id.is_empty() {
                    let _ =
                        dispatch_subcommand(http, RingAction::Resume { run_id: id }, false, user)
                            .await;
                }
            }
            text => {
                let mut turn_args = args.clone();
                turn_args.dry_run = dry_run;
                turn_args.no_wait = false;
                let (_, _, next_tid) = run_prompt_in_thread(
                    http,
                    text,
                    &turn_args,
                    active_thread_id.clone(),
                    user,
                    false,
                )
                .await;
                if next_tid.is_some() {
                    active_thread_id = next_tid;
                }
            }
        }
    }
    (ExitCode::SUCCESS, None)
}

#[derive(Debug, Deserialize)]
struct StdinApprovalCmd {
    approve: String,
    allow: bool,
    #[serde(default)]
    exclude_ops: Vec<usize>,
    #[serde(default)]
    edits: Option<Value>,
}

struct ApprovalTaskResult {
    approval_id: String,
    allow: bool,
    exclude_ops: Vec<usize>,
    edits: Option<Value>,
    send_delay_secs: Option<u64>,
}

async fn follow_run(
    http: &RingHttp,
    run_id: &str,
    user: &str,
    json_mode: bool,
    yes_safe: bool,
    dry_run: bool,
    stdin_already_consumed: bool,
) -> (ExitCode, Option<String>) {
    let stdin_is_tty = io::stdin().is_terminal();
    let stdout_is_tty = Term::stdout().is_term();

    // One stdin-reader thread for the whole follow (L-05): JSON mode reads
    // approval commands from it; human TTY mode forwards lines to the active
    // approval prompt's own channel, so no prompt ever blocks on stdin itself.
    let mut stdin_rx: Option<mpsc::UnboundedReceiver<Option<Result<String, String>>>> = None;
    let mut stdin_eof = stdin_already_consumed;
    if !stdin_already_consumed && (json_mode || stdin_is_tty) {
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) => {
                        if tx.send(Some(Ok(l))).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Some(Err(e.to_string())));
                        break;
                    }
                }
            }
            let _ = tx.send(None);
        });
        stdin_rx = Some(rx);
    }

    let mut last_seq: i64 = 0;
    let mut reconnect_attempts = 0u8;
    let mut decoder = RingSseDecoder::new();
    let mut saw_terminal = false;
    let mut final_exit = ExitCode::SUCCESS;

    let mut step_index_by_id: HashMap<String, usize> = HashMap::new();
    let mut step_title_by_id: HashMap<String, String> = HashMap::new();
    let mut step_tool_by_id: HashMap<String, String> = HashMap::new();
    let mut header_printed = false;
    let mut answer_started = false;
    let mut saw_draft_tokens = false;
    let mut pending_approvals: HashSet<String> = HashSet::new();
    let mut ctrl_c_count = 0u8;
    let mut pending_strict_delay: Option<u64> = None;

    let (apr_done_tx, mut apr_done_rx) = mpsc::unbounded_channel::<ApprovalTaskResult>();
    // The one human approval prompt currently waiting for input, if any.
    // `tx` feeds lines to its blocking thread; dropping it wakes that thread
    // with EOF when the approval is resolved elsewhere (L-05).
    struct ActivePrompt {
        id: String,
        tx: Option<std::sync::mpsc::Sender<Option<String>>>,
        abort: tokio::task::AbortHandle,
    }
    let mut active_prompt: Option<ActivePrompt> = None;

    'reconnect: loop {
        let resp = match http.open_sse(run_id, last_seq).await {
            Ok(r) => {
                reconnect_attempts = 0;
                r
            }
            Err(HttpErr::Status(st, val)) => {
                eprintln!(
                    "Stream error ({}): {}",
                    st.as_u16(),
                    extract_error_msg(&val)
                );
                return (ExitCode::from(1), None);
            }
            Err(HttpErr::Transport(_)) => {
                reconnect_attempts += 1;
                if reconnect_attempts > 3 {
                    eprintln!("lost the daemon");
                    return (ExitCode::from(1), None);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue 'reconnect;
            }
        };

        let mut byte_stream = resp.bytes_stream();

        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    ctrl_c_count = ctrl_c_count.saturating_add(1);
                    if ctrl_c_count == 1 {
                        if !json_mode {
                            println!("\ncancelling…");
                        }
                        let cancel_path = format!("/api/ring/runs/{}/cancel", encode_query_component(run_id));
                        let _ = http.post_json(&cancel_path, json!({})).await;
                    } else {
                        return (ExitCode::from(130), None);
                    }
                }
                Some(res) = apr_done_rx.recv() => {
                    // Clear the active prompt only when this result is its own
                    // (C5-N03): a stale result must not disarm a newer prompt.
                    if active_prompt.as_ref().is_some_and(|ap| ap.id == res.approval_id) {
                        active_prompt = None;
                    }
                    if pending_approvals.remove(&res.approval_id) {
                        if res.allow {
                            pending_strict_delay = res.send_delay_secs;
                        }
                        let mut body = json!({ "allow": res.allow });
                        if !res.exclude_ops.is_empty() {
                            body["exclude_ops"] = json!(res.exclude_ops);
                        }
                        if let Some(edits) = res.edits {
                            body["edits"] = edits;
                        }
                        let path = format!("/api/approvals/{}", encode_query_component(&res.approval_id));
                        if let Err(e) = http.post_json(&path, body).await {
                            report_http_err("approval", e);
                        }
                    }
                }
                stdin_msg = async {
                    match stdin_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match stdin_msg {
                        Some(Some(Ok(line))) => {
                            if !json_mode {
                                // Human mode: the line belongs to the active
                                // approval prompt, never to a stale reader.
                                if let Some(ap) = active_prompt.as_mut() {
                                    if let Some(tx) = &ap.tx {
                                        let _ = tx.send(Some(line));
                                    }
                                }
                                continue;
                            }
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            match serde_json::from_str::<StdinApprovalCmd>(trimmed) {
                                Ok(cmd) => {
                                    if !pending_approvals.contains(&cmd.approve) {
                                        eprintln!("Unknown or non-pending approval id: {}", cmd.approve);
                                        continue;
                                    }
                                    pending_approvals.remove(&cmd.approve);
                                    let mut body = json!({ "allow": cmd.allow });
                                    if !cmd.exclude_ops.is_empty() {
                                        body["exclude_ops"] = json!(cmd.exclude_ops);
                                    }
                                    if let Some(edits) = cmd.edits {
                                        body["edits"] = edits;
                                    }
                                    let path = format!("/api/approvals/{}", encode_query_component(&cmd.approve));
                                    if let Err(e) = http.post_json(&path, body).await {
                                        report_http_err("approval", e);
                                    }
                                }
                                Err(e) => {
                                    eprintln!("Invalid JSON approval on stdin: {e}");
                                }
                            }
                        }
                        Some(Some(Err(e))) => {
                            eprintln!("Stdin read error: {e}");
                            stdin_eof = true;
                            stdin_rx = None;
                            // Wake any active prompt with EOF (fail closed).
                            if let Some(ap) = active_prompt.as_mut() {
                                ap.tx = None;
                            }
                        }
                        Some(None) | None => {
                            stdin_eof = true;
                            stdin_rx = None;
                            if json_mode {
                                let to_deny: Vec<String> = pending_approvals.drain().collect();
                                for id in to_deny {
                                    let path = format!("/api/approvals/{}", encode_query_component(&id));
                                    let _ = http.post_json(&path, json!({ "allow": false })).await;
                                }
                            } else if let Some(ap) = active_prompt.as_mut() {
                                // EOF: the active prompt reads None and denies.
                                ap.tx = None;
                            }
                        }
                    }
                }
                maybe_chunk = byte_stream.next() => {
                    match maybe_chunk {
                        Some(Ok(bytes)) => {
                            let frames = decoder.push_chunk(&bytes);
                            for (seq, ev, data) in frames {
                                if let Some(s) = seq {
                                    last_seq = last_seq.max(s);
                                }
                                if json_mode {
                                    println!("{}", json!({ "seq": seq, "event": ev, "data": data }));
                                    let _ = io::stdout().flush();
                                } else {
                                    handle_human_event(
                                        &ev,
                                        &data,
                                        user,
                                        stdout_is_tty,
                                        dry_run,
                                        http,
                                        &mut header_printed,
                                        &mut answer_started,
                                        &mut saw_draft_tokens,
                                        &mut step_index_by_id,
                                        &mut step_title_by_id,
                                        &mut step_tool_by_id,
                                        &mut pending_strict_delay,
                                    ).await;
                                }

                                match ev.as_str() {
                                    "approval_required" => {
                                        if let Some(apr_id) = data["id"].as_str().map(str::to_owned) {
                                            pending_approvals.insert(apr_id.clone());
                                            if json_mode {
                                                if stdin_eof {
                                                    pending_approvals.remove(&apr_id);
                                                    let path = format!("/api/approvals/{}", encode_query_component(&apr_id));
                                                    let _ = http.post_json(&path, json!({ "allow": false })).await;
                                                }
                                            } else if !stdin_is_tty {
                                                let tool = data["tool"].as_str().unwrap_or("");
                                                pending_approvals.remove(&apr_id);
                                                println!("denied (no terminal): {tool}");
                                                let path = format!("/api/approvals/{}", encode_query_component(&apr_id));
                                                let _ = http.post_json(&path, json!({ "allow": false })).await;
                                            } else {
                                                let data_clone = data.clone();
                                                let tx = apr_done_tx.clone();
                                                let (ptx, prx) = std::sync::mpsc::channel::<Option<String>>();
                                                let prompt_lines = PromptLines { rx: prx };
                                                let handle = tokio::task::spawn_blocking(move || {
                                                    let res = prompt_user_for_approval(&data_clone, stdout_is_tty, prompt_lines);
                                                    let _ = tx.send(res);
                                                });
                                                let mut ap = ActivePrompt {
                                                    id: apr_id.clone(),
                                                    tx: Some(ptx),
                                                    abort: handle.abort_handle(),
                                                };
                                                if stdin_eof {
                                                    // No more input can arrive: close
                                                    // the channel so the prompt denies.
                                                    ap.tx = None;
                                                }
                                                active_prompt = Some(ap);
                                            }
                                        }
                                    }
                                    "approval_resolved" => {
                                        if let Some(apr_id) = data["id"].as_str() {
                                            if pending_approvals.remove(apr_id)
                                                && active_prompt
                                                    .as_ref()
                                                    .is_some_and(|ap| ap.id == apr_id)
                                            {
                                                // Resolved elsewhere: drop the line
                                                // channel so the blocked prompt wakes
                                                // with EOF; its deny result is then
                                                // discarded as no longer pending.
                                                let ap = active_prompt.take().unwrap();
                                                drop(ap.tx);
                                                ap.abort.abort();
                                            }
                                        }
                                        if !json_mode
                                            && yes_safe
                                            && data["decision"].as_str() == Some("auto_allowed")
                                        {
                                            println!("auto-allowed (safe)  {}", data["id"].as_str().unwrap_or(""));
                                        }
                                    }
                                    "done" => {
                                        saw_terminal = true;
                                        let st = data["status"].as_str().unwrap_or("failed");
                                        final_exit = match st {
                                            "completed" => ExitCode::SUCCESS,
                                            "partial" if dry_run => ExitCode::SUCCESS,
                                            "partial" => ExitCode::from(3),
                                            "cancelled" => ExitCode::from(130),
                                            _ => ExitCode::from(1),
                                        };
                                        break;
                                    }
                                    "error" => {
                                        saw_terminal = true;
                                        final_exit = ExitCode::from(1);
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                            if saw_terminal {
                                break 'reconnect;
                            }
                        }
                        Some(Err(_)) => {
                            reconnect_attempts += 1;
                            if reconnect_attempts > 3 {
                                eprintln!("lost the daemon");
                                return (ExitCode::from(1), None);
                            }
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            continue 'reconnect;
                        }
                        None => {
                            for (seq, ev, data) in decoder.finish() {
                                if let Some(s) = seq {
                                    last_seq = last_seq.max(s);
                                }
                                if json_mode {
                                    println!("{}", json!({ "seq": seq, "event": ev, "data": data }));
                                }
                                if ev == "done" {
                                    saw_terminal = true;
                                    let st = data["status"].as_str().unwrap_or("failed");
                                    final_exit = match st {
                                        "completed" => ExitCode::SUCCESS,
                                        "partial" if dry_run => ExitCode::SUCCESS,
                                        "partial" => ExitCode::from(3),
                                        "cancelled" => ExitCode::from(130),
                                        _ => ExitCode::from(1),
                                    };
                                } else if ev == "error" {
                                    saw_terminal = true;
                                    final_exit = ExitCode::from(1);
                                }
                            }
                            if saw_terminal {
                                break 'reconnect;
                            }
                            reconnect_attempts += 1;
                            if reconnect_attempts > 3 {
                                eprintln!("lost the daemon");
                                return (ExitCode::from(1), None);
                            }
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            continue 'reconnect;
                        }
                    }
                }
            }
        }
    }

    (final_exit, None)
}

#[allow(clippy::too_many_arguments)]
async fn handle_human_event(
    ev: &str,
    data: &Value,
    default_user: &str,
    stdout_is_tty: bool,
    dry_run: bool,
    http: &RingHttp,
    header_printed: &mut bool,
    answer_started: &mut bool,
    saw_draft_tokens: &mut bool,
    step_index_by_id: &mut HashMap<String, usize>,
    step_title_by_id: &mut HashMap<String, String>,
    step_tool_by_id: &mut HashMap<String, String>,
    pending_strict_delay: &mut Option<u64>,
) {
    let paint_cyan = |s: String| {
        if stdout_is_tty {
            style(s).cyan().bold().to_string()
        } else {
            s
        }
    };
    let paint_green = |s: String| {
        if stdout_is_tty {
            style(s).green().to_string()
        } else {
            s
        }
    };
    let paint_yellow = |s: String| {
        if stdout_is_tty {
            style(s).yellow().to_string()
        } else {
            s
        }
    };
    let paint_red = |s: String| {
        if stdout_is_tty {
            style(s).red().to_string()
        } else {
            s
        }
    };

    match ev {
        "run_started" if !*header_printed => {
            *header_printed = true;
            let rid = data["run_id"].as_str().unwrap_or("");
            let usr = data["user"].as_str().unwrap_or(default_user);
            println!("{}", paint_cyan(format!("ring {rid} · {usr} · air-gapped")));
        }
        "route" => {
            let kind = data["kind"].as_str().unwrap_or("chat");
            let recipes: Vec<&str> = data["recipes"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let line = match kind {
                "recipe" => format!("route  recipe {}", recipes.join(", ")),
                "planner" => format!("route  planner {}", recipes.join(", ")),
                _ => "route  chat".to_owned(),
            };
            println!("{line}");
        }
        "plan" => {
            if let Ok(plan) = serde_json::from_value::<Plan>(data["plan"].clone()) {
                step_index_by_id.clear();
                step_title_by_id.clear();
                step_tool_by_id.clear();
                if plan.revision > 1 {
                    println!("\nPLAN (revision {})", plan.revision);
                } else {
                    println!("\nPLAN");
                }
                for (i, step) in plan.steps.iter().enumerate() {
                    let idx = i + 1;
                    step_index_by_id.insert(step.id.clone(), idx);
                    step_title_by_id.insert(step.id.clone(), step.title.clone());
                    step_tool_by_id.insert(step.id.clone(), step.tool.clone());
                    println!("{}", format_plan_line(idx, step));
                }
                if let Some(cannot_arr) = data["cannot_do"].as_array() {
                    for entry in cannot_arr {
                        if let Some(text) = entry.as_str() {
                            println!("  cannot do: {text}");
                        }
                    }
                }
                println!();
            }
        }
        "step_started" => {
            let sid = data["step_id"].as_str().unwrap_or("");
            let title = data["title"].as_str().unwrap_or(sid);
            let tool = data["tool"].as_str().unwrap_or("");
            let idx = *step_index_by_id.get(sid).unwrap_or(&1);
            step_title_by_id
                .entry(sid.to_owned())
                .or_insert_with(|| title.to_owned());
            step_tool_by_id
                .entry(sid.to_owned())
                .or_insert_with(|| tool.to_owned());
            println!("  {idx} … {title}");
        }
        "step_result" => {
            let sid = data["step_id"].as_str().unwrap_or("");
            let st_str = data["status"].as_str().unwrap_or("done");
            let summary = data["summary"].as_str().unwrap_or("");
            let dur = data["duration_ms"].as_u64().unwrap_or(0);
            let idx = *step_index_by_id.get(sid).unwrap_or(&1);
            let title = step_title_by_id.get(sid).map(String::as_str).unwrap_or(sid);
            let tool = step_tool_by_id.get(sid).map(String::as_str).unwrap_or("");

            if st_str == "skipped_dry_run" {
                println!("{}", paint_yellow(format!("DRY RUN  {tool}")));
                let preview = &data["output_preview"];
                if let Some(kind) = preview.get("kind").and_then(|v| v.as_str()) {
                    match kind {
                        "file_ops" => {
                            if let Ok(fp) =
                                serde_json::from_value::<FileOpsPreview>(preview.clone())
                            {
                                println!(
                                    "{}",
                                    format_file_ops_preview(&fp, false, &HashSet::new())
                                );
                            }
                        }
                        "email" => println!("{}", format_email_preview(preview)),
                        _ => {}
                    }
                }
            }

            let status = match st_str {
                "done" => StepStatus::Done,
                "failed" => StepStatus::Failed,
                "skipped" => StepStatus::Skipped,
                "skipped_dry_run" => StepStatus::SkippedDryRun,
                "denied" => StepStatus::Denied,
                _ => StepStatus::Done,
            };
            let line = format_step_result(idx, status, title, summary, dur);
            let styled = match status {
                StepStatus::Done => paint_green(line),
                StepStatus::Failed => paint_red(line),
                StepStatus::Denied | StepStatus::SkippedDryRun | StepStatus::Skipped => {
                    paint_yellow(line)
                }
                _ => line,
            };
            println!("{styled}");
        }
        "thinking" => {
            let txt = data["text"].as_str().unwrap_or("");
            if !txt.is_empty() {
                println!("  · {txt}");
            }
        }
        "agent_thought" => {
            let bot = data["bot_id"].as_str().unwrap_or("");
            let txt = data["text"].as_str().unwrap_or("");
            if !txt.is_empty() {
                println!("    [{bot}] {txt}");
            }
        }
        "delegation" => {
            let bot = data["bot_id"].as_str().unwrap_or("");
            let st = data["status"].as_str().unwrap_or("");
            let task = data["task"].as_str().unwrap_or("");
            println!("    ↳ {bot}  {st}  {task}");
        }
        "missing_input" => {
            let kind = data["kind"].as_str().unwrap_or("input");
            let q = data["query"].as_str().unwrap_or("");
            println!(
                "{}",
                paint_yellow(format!(
                    "  ! missing {kind}: '{q}' — resolve in workspace/overlay"
                ))
            );
        }
        "artifact" => {
            let kind = data["kind"].as_str().unwrap_or("file");
            let id = data["id"].as_str().unwrap_or("");
            let rid = data["run_id"].as_str().unwrap_or("");
            println!("  artifact {kind} {id}   save: sovereign ring show {rid} --save <dir>");
        }
        "verifier" if data["ok"].as_bool() == Some(false) => {
            if let Some(items) = data["unsupported"].as_array() {
                for u in items {
                    let txt = u["text"].as_str().unwrap_or("");
                    let reason = u["reason"].as_str().unwrap_or("");
                    println!(
                        "{}",
                        paint_yellow(format!("  ! unsupported: {txt} ({reason})"))
                    );
                }
            }
        }
        "undo_available" => {
            if let Some(secs) = pending_strict_delay.take() {
                if let Some(jid) = data["journal_id"].as_str() {
                    run_send_countdown(http, jid, secs).await;
                }
            }
        }
        "token" => {
            let is_draft = data["draft"].as_bool() == Some(true);
            let is_final = data["draft"].as_bool() == Some(false);
            if !*answer_started {
                *answer_started = true;
                println!("\nANSWER");
            }
            if is_draft {
                *saw_draft_tokens = true;
                if let Some(delta) = data["delta"].as_str() {
                    print!("{delta}");
                    let _ = io::stdout().flush();
                }
            } else if is_final {
                if !*saw_draft_tokens {
                    if let Some(delta) = data["delta"].as_str() {
                        print!("{delta}");
                        let _ = io::stdout().flush();
                    }
                } else if data["verified"].as_bool() == Some(false) {
                    if let Some(delta) = data["delta"].as_str() {
                        println!("\n[verified fallback]\n{delta}");
                    }
                }
                *saw_draft_tokens = false;
            } else if let Some(delta) = data["delta"].as_str() {
                print!("{delta}");
                let _ = io::stdout().flush();
            }
        }
        "done" => {
            if *answer_started {
                println!();
            }
            let raw_status = data["status"].as_str().unwrap_or("completed");
            let status_label = if dry_run && raw_status == "partial" {
                "partial (dry run)"
            } else {
                raw_status
            };
            let dur_s = (data["duration_ms"].as_u64().unwrap_or(0) as f64 / 1000.0).round() as u64;
            let net_str = match http.fetch_netmon().await {
                Some(info) => match info.net_status {
                    NetStatus::Clean => "0 external connections".to_owned(),
                    NetStatus::LanScoped(ref list) => {
                        format!("{} LAN-scoped mail connection(s)", list.len())
                    }
                    NetStatus::Violation(_) => {
                        format!("{} external connections", info.observations.len())
                    }
                    NetStatus::MonitorError(_) => "netmon unavailable".to_owned(),
                },
                None => "netmon unavailable".to_owned(),
            };
            let head = format!("\nDONE  {status_label} · {dur_s}s · {net_str}");
            println!(
                "{}",
                if raw_status == "failed" {
                    paint_red(head)
                } else {
                    paint_cyan(head)
                }
            );
            if let Some(sum) = data["summary"].as_str() {
                if !sum.is_empty() {
                    println!("  {sum}");
                }
            }
            if let Some(rem) = data["remaining"].as_array() {
                for r in rem {
                    if let Some(s) = r.as_str() {
                        println!("  not done: {s}");
                    }
                }
            }
            if let Some(undos) = data["undo"].as_array() {
                for u in undos {
                    if let Some(jid) = u.as_str() {
                        println!("  undo: sovereign ring undo {jid}");
                    }
                }
            }
        }
        "error" => {
            if *answer_started {
                println!();
            }
            let code = data["code"].as_str().unwrap_or("error");
            let msg = data["message"].as_str().unwrap_or("unknown error");
            eprintln!("{}", paint_red(format!("ERROR {code}: {msg}")));
        }
        _ => {}
    }
}

async fn run_send_countdown(http: &RingHttp, journal_id: &str, secs: u64) {
    if secs == 0 {
        return;
    }
    print!("sending in ");
    let _ = io::stdout().flush();
    for rem in (1..=secs).rev() {
        print!("{rem}… ");
        let _ = io::stdout().flush();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                let path = format!("/api/ring/undo/{}", encode_query_component(journal_id));
                let _ = http.post_json(&path, json!({})).await;
                println!("\nsend cancelled");
                return;
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
    println!("sent");
}

/// Line source for approval prompts: fed by the single stdin-reader thread
/// owned by `follow_run` (L-05). A closed channel (EOF, or the prompt was
/// resolved elsewhere and its sender dropped) reads as EOF, so prompts fail
/// closed and never block on the process stdin directly.
struct PromptLines {
    rx: std::sync::mpsc::Receiver<Option<String>>,
}

impl PromptLines {
    fn read_line(&self, buf: &mut String) -> bool {
        match self.rx.recv() {
            Ok(Some(line)) => {
                buf.clear();
                buf.push_str(&line);
                true
            }
            Ok(None) | Err(_) => false,
        }
    }
}

fn prompt_user_for_approval(
    data: &Value,
    stdout_is_tty: bool,
    lines: PromptLines,
) -> ApprovalTaskResult {
    let approval_id = data["id"].as_str().unwrap_or("").to_owned();
    let tool = data["tool"].as_str().unwrap_or("");
    let tier = data["tier"].as_str().unwrap_or("confirm");
    let risk = data["risk"].as_str().unwrap_or("medium");
    let summary = data["summary"].as_str().unwrap_or("");
    let preview = &data["preview"];

    let mut out: Box<dyn Write> = if stdout_is_tty {
        Box::new(io::stdout())
    } else {
        Box::new(io::stderr())
    };
    match tier {
        "safe" => {
            let reason = preview["reason"]
                .as_str()
                .unwrap_or("added after untrusted content was read");
            let _ = writeln!(out, "\nAPPROVE  {tool}  ({tier})");
            let _ = writeln!(out, "  {summary}");
            let _ = writeln!(out, "  reason: {reason}");
            let _ = write!(out, "[a]llow  [d]eny  > ");
            let _ = out.flush();
            let mut line = String::new();
            let allow = lines.read_line(&mut line) && line.trim().eq_ignore_ascii_case("a");
            ApprovalTaskResult {
                approval_id,
                allow,
                exclude_ops: Vec::new(),
                edits: None,
                send_delay_secs: None,
            }
        }
        "strict" => {
            let _ = writeln!(
                out,
                "\nSEND EMAIL  {tool}  ({risk}) — this leaves the computer"
            );
            let _ = writeln!(out, "{}", format_email_preview(preview));
            let policy_ok = preview["policy"]["ok"].as_bool().unwrap_or(true);
            if !policy_ok {
                if let Some(vs) = preview["policy"]["violations"].as_array() {
                    for v in vs {
                        let _ = writeln!(
                            out,
                            "  violation: {}",
                            v.as_str().unwrap_or("policy violation")
                        );
                    }
                }
                let _ = write!(out, "[d]eny  > ");
                let _ = out.flush();
                let mut line = String::new();
                let _ = lines.read_line(&mut line);
                return ApprovalTaskResult {
                    approval_id,
                    allow: false,
                    exclude_ops: Vec::new(),
                    edits: None,
                    send_delay_secs: None,
                };
            }

            let _ = write!(out, "type \"send\" to send, [e]dit, or [d]eny  > ");
            let _ = out.flush();
            let mut line = String::new();
            if !lines.read_line(&mut line) {
                return ApprovalTaskResult {
                    approval_id,
                    allow: false,
                    exclude_ops: Vec::new(),
                    edits: None,
                    send_delay_secs: None,
                };
            }
            let resp = line.trim();
            if resp == "send" {
                let delay = preview["send_delay_secs"].as_u64();
                return ApprovalTaskResult {
                    approval_id,
                    allow: true,
                    exclude_ops: Vec::new(),
                    edits: None,
                    send_delay_secs: delay,
                };
            }
            if resp.eq_ignore_ascii_case("e") {
                if let Some(edits) = edit_email_in_editor(preview) {
                    let delay = preview["send_delay_secs"].as_u64();
                    return ApprovalTaskResult {
                        approval_id,
                        allow: true,
                        exclude_ops: Vec::new(),
                        edits: Some(edits),
                        send_delay_secs: delay,
                    };
                }
            }
            ApprovalTaskResult {
                approval_id,
                allow: false,
                exclude_ops: Vec::new(),
                edits: None,
                send_delay_secs: None,
            }
        }
        _ => {
            let parsed_fp = serde_json::from_value::<FileOpsPreview>(preview.clone()).ok();
            let mut excluded: HashSet<usize> = HashSet::new();
            let mut view_all = false;
            loop {
                let _ = writeln!(out, "\nAPPROVE  {tool}  ({risk})");
                if !summary.is_empty() {
                    let _ = writeln!(out, "  {summary}");
                }
                if let Some(ref fp) = parsed_fp {
                    let _ = writeln!(out, "{}", format_file_ops_preview(fp, view_all, &excluded));
                } else {
                    let _ = writeln!(out, "  You can undo this afterwards.");
                }
                let _ = write!(out, "[a]llow  [d]eny  [v]iew all  [x] exclude…  > ");
                let _ = out.flush();

                let mut line = String::new();
                if !lines.read_line(&mut line) {
                    return ApprovalTaskResult {
                        approval_id,
                        allow: false,
                        exclude_ops: Vec::new(),
                        edits: None,
                        send_delay_secs: None,
                    };
                }
                match line.trim().to_ascii_lowercase().as_str() {
                    "a" => {
                        let mut sorted_ex: Vec<usize> = excluded.into_iter().collect();
                        sorted_ex.sort_unstable();
                        return ApprovalTaskResult {
                            approval_id,
                            allow: true,
                            exclude_ops: sorted_ex,
                            edits: None,
                            send_delay_secs: None,
                        };
                    }
                    "v" => {
                        view_all = true;
                    }
                    "x" => {
                        let _ = write!(out, "exclude which? (numbers, e.g. 3 7-9) > ");
                        let _ = out.flush();
                        let mut spec = String::new();
                        if lines.read_line(&mut spec) {
                            for idx in parse_exclude_numbers(&spec) {
                                excluded.insert(idx);
                            }
                        }
                    }
                    _ => {
                        return ApprovalTaskResult {
                            approval_id,
                            allow: false,
                            exclude_ops: Vec::new(),
                            edits: None,
                            send_delay_secs: None,
                        };
                    }
                }
            }
        }
    }
}

fn parse_exclude_numbers(spec: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for tok in spec.split(|c: char| c.is_whitespace() || c == ',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Some((a, b)) = t.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<usize>(), b.trim().parse::<usize>()) {
                if start <= end {
                    out.extend(start..=end);
                }
            }
        } else if let Ok(n) = t.parse::<usize>() {
            out.push(n);
        }
    }
    out
}

/// Split an `$EDITOR` value into program + args, honouring single/double
/// quotes (C4-11): `"code --wait"` and `"\"C:\\Program Files\\ed.exe\" -f"`.
fn split_editor_command(editor: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has_cur = false;
    for ch in editor.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                has_cur = true;
            }
            None if ch.is_whitespace() => {
                if has_cur || !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
            }
            None => {
                cur.push(ch);
                has_cur = true;
            }
        }
    }
    if has_cur || !cur.is_empty() {
        parts.push(cur);
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect()
}

/// Deletes the draft temp file on every exit path (C4-11).
struct TempFileGuard(std::path::PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn edit_email_in_editor(preview: &Value) -> Option<Value> {
    let subj = preview["subject"].as_str().unwrap_or("");
    let body = preview["body"].as_str().unwrap_or("");
    let tmp_path =
        std::env::temp_dir().join(format!("maos_ring_edit_{}.txt", uuid::Uuid::new_v4()));
    let initial = format!("Subject: {subj}\n\n{body}");
    std::fs::write(&tmp_path, initial).ok()?;
    let _tmp_guard = TempFileGuard(tmp_path.clone());

    let editor = std::env::var("EDITOR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_owned()
            } else {
                "vi".to_owned()
            }
        });
    let parts = split_editor_command(&editor);
    let status = match parts.split_first() {
        Some((prog, args)) => std::process::Command::new(prog)
            .args(args)
            .arg(&tmp_path)
            .status(),
        None => return None,
    };
    let edited_text = std::fs::read_to_string(&tmp_path).ok();
    if !status.map(|s| s.success()).unwrap_or(false) {
        return None;
    }
    let text = edited_text?;
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let new_subj = first
        .strip_prefix("Subject:")
        .map(str::trim)
        .unwrap_or(subj)
        .to_owned();
    let rest: Vec<&str> = lines.collect();
    let new_body = rest.join("\n").trim_start_matches('\n').to_owned();
    Some(json!({ "subject": new_subj, "body": new_body }))
}

fn print_run_snapshot(val: &Value, default_user: &str) {
    let run = &val["run"];
    let rid = run["run_id"].as_str().unwrap_or("");
    let st = run["status"].as_str().unwrap_or("");
    let summary = run["summary"].as_str().unwrap_or("");
    println!("ring {rid} · {default_user} · status: {st}");
    if let Ok(plan) = serde_json::from_value::<Plan>(val["plan"].clone()) {
        println!("\nPLAN");
        for (i, step) in plan.steps.iter().enumerate() {
            println!("{}", format_plan_line(i + 1, step));
        }
    }
    if !summary.is_empty() {
        println!("\n{summary}");
    }
    if let Some(undos) = run["undoable"].as_array() {
        for u in undos {
            if let Some(jid) = u.as_str() {
                println!("  undo: sovereign ring undo {jid}");
            }
        }
    }
}

fn unique_save_path(dir: &Path, raw_name: &str) -> PathBuf {
    let safe_name = Path::new(raw_name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("artifact.bin");
    let direct = dir.join(safe_name);
    if !direct.exists() {
        return direct;
    }
    let stem = Path::new(safe_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact");
    let ext = Path::new(safe_name).extension().and_then(|s| s.to_str());
    let mut n = 2usize;
    loop {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let cand = dir.join(candidate_name);
        if !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

fn extract_error_msg(val: &Value) -> String {
    val.get("error")
        .and_then(|v| v.as_str())
        .or_else(|| val.get("message").and_then(|v| v.as_str()))
        .or_else(|| val.get("raw").and_then(|v| v.as_str()))
        .unwrap_or("unknown error")
        .to_owned()
}

fn report_http_err(context: &str, err: HttpErr) {
    match err {
        HttpErr::Transport(e) => eprintln!("{context}: connection error: {e}"),
        HttpErr::Status(st, val) => {
            eprintln!("{context} ({}): {}", st.as_u16(), extract_error_msg(&val))
        }
    }
}

fn status_glyph(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Pending => "○",
        StepStatus::Running | StepStatus::WaitingApproval => "…",
        StepStatus::Done => "✓",
        StepStatus::Failed => "✗",
        StepStatus::Skipped | StepStatus::SkippedDryRun => "–",
        StepStatus::Denied => "⊘",
    }
}

pub fn format_plan_line(index: usize, step: &PlanStep) -> String {
    let glyph = status_glyph(step.status);
    let needs_you = matches!(step.tier, Tier::Confirm | Tier::Strict);
    if needs_you {
        format!("  {index} {glyph} {:<52} needs you", step.title)
    } else {
        format!("  {index} {glyph} {}", step.title)
    }
}

pub fn format_step_result(
    index: usize,
    status: StepStatus,
    title: &str,
    summary: &str,
    duration_ms: u64,
) -> String {
    let glyph = status_glyph(status);
    let secs = duration_ms as f64 / 1000.0;
    format!("  {index} {glyph} {:<52} {summary}   {secs:.1}s", title)
}

fn folder_label_for_op(item: &FileOpPreviewItem) -> String {
    let vpath = item.to.as_ref().or(item.from.as_ref());
    match vpath {
        Some(vp) => {
            let trimmed = vp.rel().trim_matches('/');
            let mut parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
            if parts.len() >= 2 {
                parts.pop();
                format!("{}/", parts.last().unwrap_or(&""))
            } else {
                format!("{}:/", vp.root())
            }
        }
        None => "./".to_owned(),
    }
}

fn file_name_from_vpath(vpath: &Option<sovereign_agent::ring::VPath>) -> String {
    match vpath {
        Some(vp) => vp
            .rel()
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(vp.rel())
            .to_owned(),
        None => String::new(),
    }
}

pub fn format_file_ops_preview(
    preview: &FileOpsPreview,
    view_all: bool,
    excluded: &HashSet<usize>,
) -> String {
    let mut lines = Vec::new();
    let mut mkdirs = Vec::new();
    let mut grouped: BTreeMap<String, Vec<&FileOpPreviewItem>> = BTreeMap::new();
    let mut stay_count = preview.counts.skipped;
    let mut stay_root: Option<String> = None;

    for item in &preview.ops {
        let is_excluded = excluded.contains(&item.idx);
        let is_skipped = item.conflict == Some(PreviewConflict::Skipped);
        if item.op == OpKind::Mkdir {
            if !is_excluded && !is_skipped {
                if let Some(ref to) = item.to {
                    let seg = to
                        .rel()
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(to.rel());
                    mkdirs.push(format!("+ {seg}/"));
                }
            }
            continue;
        }
        if is_excluded || is_skipped {
            stay_count += 1;
            if stay_root.is_none() {
                stay_root = item.from.as_ref().map(|f| format!("{}:/", f.root()));
            }
            continue;
        }
        let folder = folder_label_for_op(item);
        grouped.entry(folder).or_default().push(item);
    }

    if !mkdirs.is_empty() {
        lines.push(format!("  {}", mkdirs.join("  ")));
    }

    let ordered: Vec<(String, &FileOpPreviewItem)> = grouped
        .into_iter()
        .flat_map(|(folder, items)| items.into_iter().map(move |it| (folder.clone(), it)))
        .collect();

    let total = ordered.len();
    let show_limit = if view_all { total } else { 5.min(total) };

    for (folder, item) in ordered.iter().take(show_limit) {
        let from_name = file_name_from_vpath(&item.from);
        let to_name = file_name_from_vpath(&item.to);
        let entry = match item.conflict {
            Some(PreviewConflict::Renamed) if !from_name.is_empty() && !to_name.is_empty() => {
                format!("{from_name} → {to_name}     (name taken)")
            }
            _ if !to_name.is_empty() => to_name,
            _ => from_name,
        };
        if view_all {
            lines.push(format!("  [{}] {:<10} {entry}", item.idx, folder));
        } else {
            lines.push(format!("  {:<10} {entry}", folder));
        }
    }

    if !view_all && total > 5 {
        lines.push(format!("  … {} more   (v = view all)", total - 5));
    } else if preview.truncated {
        lines.push("  … preview truncated by daemon".to_owned());
    }

    if stay_count > 0 {
        let root_label = stay_root.unwrap_or_else(|| "source".to_owned());
        lines.push(format!("  {stay_count} files stay in {root_label}"));
    }

    lines.push("  You can undo this afterwards.".to_owned());
    lines.join("\n")
}

pub fn format_email_preview(preview: &Value) -> String {
    let from = preview["from"].as_str().unwrap_or("");
    let to = preview["to"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let cc = preview["cc"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let subject = preview["subject"].as_str().unwrap_or("");
    let body = preview["body"].as_str().unwrap_or("");
    let delay = preview["send_delay_secs"].as_u64().unwrap_or(10);

    let mut lines = Vec::new();
    lines.push(format!("  From     {from}"));
    lines.push(format!("  To       {to}"));
    if !cc.is_empty() {
        lines.push(format!("  Cc       {cc}"));
    }
    lines.push(format!("  Subject  {subject}"));
    let border = "─".repeat(61);
    lines.push(format!("  ┌{border}"));
    for bline in body.lines() {
        lines.push(format!("  │ {bline}"));
    }
    if body.is_empty() {
        lines.push("  │".to_owned());
    }
    lines.push(format!("  └{border}"));

    if let Some(atts) = preview["attachments"].as_array() {
        for att in atts {
            let name = att["name"].as_str().unwrap_or("");
            let size = att["size"].as_u64().unwrap_or(0);
            let sha: String = att["sha256"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(6)
                .collect();
            lines.push(format!("  Attach   {name} · {size} B · sha256 {sha}…"));
        }
    }

    let policy_ok = preview["policy"]["ok"].as_bool().unwrap_or(true);
    let verif_ok = preview["verifier"]["ok"].as_bool().unwrap_or(true);
    lines.push(format!(
        "  Checks   recipients {} · numbers {}",
        if policy_ok { "allowed" } else { "blocked" },
        if verif_ok { "verified" } else { "unverified" }
    ));
    lines.push(format!(
        "  Sends after {delay} s; press Ctrl+C in that time to cancel the send."
    ));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_agent::ring::Effect;

    fn safe_prompt_lines(lines: &[&str]) -> PromptLines {
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        for l in lines {
            tx.send(Some((*l).to_owned())).unwrap();
        }
        drop(tx);
        PromptLines { rx }
    }

    fn safe_approval_data() -> Value {
        json!({
            "id": "apr_test1",
            "tool": "read_document",
            "tier": "safe",
            "summary": "Read a file",
            "preview": { "reason": "added after untrusted content was read" }
        })
    }

    #[test]
    fn prompt_reads_lines_from_channel_not_stdin() {
        // Preloaded "a" must allow without touching the real stdin.
        let res = prompt_user_for_approval(&safe_approval_data(), false, safe_prompt_lines(&["a"]));
        assert!(res.allow);
        assert_eq!(res.approval_id, "apr_test1");
        // Deny answer and EOF (channel closed) both fail closed.
        let res = prompt_user_for_approval(&safe_approval_data(), false, safe_prompt_lines(&["d"]));
        assert!(!res.allow);
        let res = prompt_user_for_approval(&safe_approval_data(), false, safe_prompt_lines(&[]));
        assert!(!res.allow);
    }

    #[test]
    fn split_editor_command_handles_flags_and_quotes() {
        assert_eq!(split_editor_command("notepad"), vec!["notepad"]);
        assert_eq!(split_editor_command("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_editor_command("\"C:\\Program Files\\ed.exe\" -f"),
            vec!["C:\\Program Files\\ed.exe", "-f"]
        );
        assert!(split_editor_command("  ").is_empty());
    }

    #[test]
    fn formatters_return_plain_strings_without_ansi() {
        let step_pending = PlanStep {
            id: "a.move".to_owned(),
            recipe: Some("file_organize".to_owned()),
            tool: "move_files".to_owned(),
            title: "Move files".to_owned(),
            agent: "lead".to_owned(),
            effect: Effect::LocalWrite,
            tier: Tier::Confirm,
            args: json!({}),
            fill: Vec::new(),
            status: StepStatus::Pending,
        };
        let plan_line = format_plan_line(3, &step_pending);
        assert!(plan_line.contains("3 ○ Move files"));
        assert!(plan_line.contains("needs you"));
        assert!(!plan_line.contains('\x1b'));

        let res_line = format_step_result(1, StepStatus::Done, "Scan", "14 files", 300);
        assert!(res_line.contains("1 ✓ Scan"));
        assert!(res_line.contains("14 files"));
        assert!(res_line.contains("0.3s"));
        assert!(!res_line.contains('\x1b'));

        let email = format_email_preview(&json!({
            "from": "ring@maos.local",
            "to": ["priya@maos.local"],
            "cc": [],
            "subject": "Totals",
            "body": "Total is 42.",
            "attachments": [],
            "policy": { "ok": true },
            "verifier": { "ok": true },
            "send_delay_secs": 10
        }));
        assert!(email.contains("From     ring@maos.local"));
        assert!(email.contains("Subject  Totals"));
        assert!(email.contains("Sends after 10 s"));
        assert!(!email.contains('\x1b'));
    }

    const TEST_CA_CERT_PEM: &str = concat!(
        "-----BEGIN CERTIFICATE-----\n",
        "MIICrzCCAZegAwIBAgIJAJ3KQvRIvbqtMA0GCSqGSIb3DQEBCwUAMBcxFTATBgNV\n",
        "BAMTDG1hb3MtdGVzdC1jYTAeFw0yNjEyMTcwODE3MDZaFw0zNjEyMTgwODE3MDZa\n",
        "MBcxFTATBgNVBAMTDG1hb3MtdGVzdC1jYTCCASIwDQYJKoZIhvcNAQEBBQADggEP\n",
        "ADCCAQoCggEBAM+NQn7x9ZaVlsSwRNTeTaC+n9YJtdXXdiOGsGTFkU8UqkjrtnZc\n",
        "EpGExmoEUDBUHgMTO+0vRvRCPPNDxFC5oemQiG8XUiCxNabfnfL29kpKsklU0EC\n",
        "PHa6hx2sQeFKm6uEwIAvy7ZL1YvK1dKDxN4Zfn73R2/3SbP78VCFihebWJfRxgzK\n",
        "o4e4FDdo90cCOlfsZruSzAuVthZyYJYxymrVqc8SbstLLuN+vCY0BIQ5tS/on119\n",
        "gSCRp7W3MuH9aYkTY/wtZLTFDNh0+e7uwHAAgB088Rq681uMElM2opiX0dDnPiGI\n",
        "UU9n7YqTqxs+/9QmewnqcxTOE81/egkCd/xkCAwEAATANBgkqhkiG9w0BAQsFAAOC\n",
        "AQEAazTdnVlFK/Z0fx7x/12hSbOK+/Z6zrl/FO3quN3Z8Y5gobZXHrKzF4i2Re9R\n",
        "dzThMvEsSiVlapkeRJ/nN8I3htmyp62J/b6EJpMFKGG2JL6WyrO/eLw+v/wwbu6T\n",
        "DQ5sflzSFRuz/D0Qlr5oUH2zOyy24Gn/BKPq5Sfmy6++NpfnZEhULIg+S53o4rF6\n",
        "PRmS0wwsIUOy1A9GLDP78foDRxqm1Y0VrlibFZJunc90J1WJsrTtUj1E/MTi8NYm\n",
        "0ztfapaOsCOmeyb/HaeKZKRautrDWYYXm1zioPW9BW9lfM2MoyWoJ+hdmjktT8gF\n",
        "GFFDYE4S7yFVKQhT7gLBHj2ilg==\n",
        "-----END CERTIFICATE-----\n"
    );

    fn temp_doctor_cfg(label: &str) -> (PathBuf, SovereignConfig) {
        let root = std::env::temp_dir().join(format!(
            "sovereign-mail-cli-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let cfg_path = root.join("sovereign.toml");
        std::fs::write(
            &cfg_path,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&cfg_path), None).unwrap();
        (root, cfg)
    }

    #[test]
    fn mail_password_stores_scoped_per_user_secret() {
        let (root, cfg) = temp_doctor_cfg("pw");
        let path_a = store_mail_password_for_user(&cfg, "usr_alice", "alpha-pass").unwrap();
        let path_b = store_mail_password_for_user(&cfg, "local:bob", "beta-pass").unwrap();
        assert_ne!(path_a, path_b);
        assert_eq!(
            sovereign_safety::load_secret_scoped(&path_a, "usr_alice")
                .unwrap()
                .as_deref(),
            Some("alpha-pass")
        );
        assert_eq!(
            sovereign_safety::load_secret_scoped(&path_b, "local:bob")
                .unwrap()
                .as_deref(),
            Some("beta-pass")
        );
        assert!(store_mail_password_for_user(&cfg, "usr_alice", "").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mail_doctor_passes_with_valid_lan_tls_pem_account_and_secret() {
        let (root, mut cfg) = temp_doctor_cfg("doctor_ok");
        let ca_path = root.join("lan-ca.pem");
        std::fs::write(&ca_path, TEST_CA_CERT_PEM).unwrap();

        cfg.ring.mail.enabled = true;
        cfg.ring.mail.smtp_host = "192.168.1.50".to_owned();
        cfg.ring.mail.smtp_port = 587;
        cfg.ring.mail.smtp_tls = "starttls".to_owned();
        cfg.ring.mail.allowed_host_cidrs = vec![crate::config::IpCidr::parse("192.168.1.0/24").unwrap()];
        cfg.ring.mail.ca_cert_path = Some(ca_path);

        let store = sovereign_agent::ring::RingStore::open(
            sovereign_kb::vault::UserStore::ring_db_path(&cfg.data_dir),
        )
        .unwrap();
        store
            .upsert_mail_account("usr_priya", "priya@maos.local", "Priya", "priya", true)
            .unwrap();
        store_mail_password_for_user(&cfg, "usr_priya", "smtp-secret").unwrap();

        let report = run_mail_doctor_checks(&cfg, "usr_priya");
        assert_eq!(report.fail_count(), 0, "checks: {:?}", report.checks);
        assert_eq!(report.warn_count(), 0, "checks: {:?}", report.checks);
        assert_eq!(run_mail_doctor(&cfg, Some("usr_priya")), ExitCode::SUCCESS);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mail_doctor_reports_failures_for_bad_tls_cidr_pem_and_secret() {
        let (root, mut cfg) = temp_doctor_cfg("doctor_fail");
        let bad_ca = root.join("bad-ca.pem");
        std::fs::write(&bad_ca, "not a valid pem").unwrap();

        cfg.ring.mail.enabled = true;
        cfg.ring.mail.smtp_host = "10.0.0.5".to_owned();
        cfg.ring.mail.smtp_tls = "none".to_owned();
        cfg.ring.mail.allowed_host_cidrs = vec![crate::config::IpCidr::parse("0.0.0.0/0").unwrap()];
        cfg.ring.mail.ca_cert_path = Some(bad_ca);
        cfg.ring.mail.smtp_username = "operator".to_owned();

        // Corrupt secret file
        let bad_secret = sovereign_safety::default_user_mail_secret_path(&cfg.data_dir, "usr_bad");
        std::fs::create_dir_all(bad_secret.parent().unwrap()).unwrap();
        std::fs::write(&bad_secret, b"corrupted-secret-blob").unwrap();

        let report = run_mail_doctor_checks(&cfg, "usr_bad");
        assert!(report.fail_count() >= 4, "checks: {:?}", report.checks);
        let by_name: HashMap<&str, DoctorStatus> =
            report.checks.iter().map(|c| (c.name, c.status)).collect();
        assert_eq!(by_name["allowed_host_cidrs"], DoctorStatus::Fail);
        assert_eq!(by_name["tls_policy"], DoctorStatus::Fail);
        assert_eq!(by_name["ca_cert_pem"], DoctorStatus::Fail);
        assert_eq!(by_name["mail_secret"], DoctorStatus::Fail);
        assert_eq!(run_mail_doctor(&cfg, Some("usr_bad")), ExitCode::FAILURE);

        let _ = std::fs::remove_dir_all(root);
    }
}
