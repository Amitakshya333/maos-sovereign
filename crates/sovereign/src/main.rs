#![forbid(unsafe_code)]

//! `sovereign` daemon & CLI entrypoint.

use clap::{Parser, Subcommand};
use sovereign::audit::AuditStore;
use sovereign::bots::load_bots;
use sovereign::config::SovereignConfig;
use sovereign::server::{format_ingest_summary, run_daemon, AppServices};
use sovereign::services::{
    build_gpu_coordinator, build_ingest_pipeline, build_ingest_pipeline_with_vision, open_kb_store,
    vision_client_from_llm,
};
use sovereign_types::KbStore;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "sovereign",
    version,
    about = "MAOS Sovereign local AI workspace"
)]
struct Cli {
    /// Override path to sovereign.toml.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Override data_dir (where kb.sqlite, audit.jsonl, and daemon.token reside).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the HTTP/SSE API daemon and static web GUI server.
    Daemon {
        /// Bind 0.0.0.0 and lift loopback Host/Origin restriction (Bearer auth stays enforced).
        #[arg(long)]
        lan: bool,
        /// Override listening port.
        #[arg(long)]
        port: Option<u16>,
    },
    /// Ingest a file or directory into the local knowledge base.
    Ingest {
        /// File or directory path to ingest.
        path: PathBuf,
        /// Force OCR-only fallback without loading the local VLM for drawings/scans.
        #[arg(long)]
        no_vision: bool,
    },
    /// Search the local knowledge base.
    Search {
        /// Search query string.
        query: String,
        /// Maximum number of chunks to return.
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Audit log inspection and verification commands.
    Audit {
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Query running daemon status (or report local offline status).
    Status {
        /// Continuously poll daemon status every 2 seconds.
        #[arg(long)]
        watch: bool,
    },
    /// Stream a chat request to an agent persona (requires C2/C3 LLM runtime).
    Chat {
        /// Prompt message for the agent.
        message: String,
        /// Persona ID from bots/*.toml.
        #[arg(long, default_value = "lead")]
        bot: String,
    },
}

#[derive(Debug, Subcommand)]
enum AuditAction {
    /// Verify the SHA-256 hash chain and tail head of audit.jsonl.
    Verify,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let cfg = match SovereignConfig::load(cli.config.as_deref(), cli.data_dir.as_deref()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return ExitCode::from(2);
        }
    };

    let Some(command) = cli.command else {
        println!(
            "sovereign {} (use `sovereign daemon`, `ingest`, `search`, `audit verify`, `status`, or `--help`)",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    };

    match command {
        Commands::Daemon { lan, port } => match cmd_daemon(cfg, lan, port).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Daemon error: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Ingest { path, no_vision } => match cmd_ingest(&cfg, &path, no_vision).await {
            Ok(code) => code,
            Err(err) => {
                eprintln!("Ingest error: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Search { query, limit } => match cmd_search(&cfg, &query, limit) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Search error: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Audit { action } => match action {
            AuditAction::Verify => cmd_audit_verify(&cfg),
        },
        Commands::Status { watch } => match cmd_status(&cfg, watch).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Status error: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Chat { message: _, bot } => {
            eprintln!(
                "Error (unavailable): local LLM runtime and agent loop (C2/C3) are not yet enabled for bot '{bot}'"
            );
            ExitCode::FAILURE
        }
    }
}

async fn cmd_daemon(
    cfg: SovereignConfig,
    lan: bool,
    port: Option<u16>,
) -> sovereign_types::Result<()> {
    let kb = open_kb_store(&cfg)?;
    let llm = build_gpu_coordinator(&cfg);
    let vision = vision_client_from_llm(llm.as_ref());
    let pipeline = Arc::new(build_ingest_pipeline_with_vision(&cfg, vision));
    let audit = Arc::new(AuditStore::open(&cfg.data_dir)?);
    let bots = load_bots(&cfg.bots_dir)?;
    let gpu = llm.map(|l| l.coordinator);
    run_daemon(
        cfg,
        lan,
        port,
        AppServices {
            kb,
            pipeline,
            audit,
            bots,
            gpu,
        },
    )
    .await
}

async fn cmd_ingest(
    cfg: &SovereignConfig,
    path: &Path,
    no_vision: bool,
) -> sovereign_types::Result<ExitCode> {
    let kb = open_kb_store(cfg)?;
    let llm = if no_vision {
        None
    } else {
        build_gpu_coordinator(cfg)
    };
    let vision = vision_client_from_llm(llm.as_ref());
    let pipeline = Arc::new(if vision.is_some() {
        build_ingest_pipeline_with_vision(cfg, vision)
    } else {
        build_ingest_pipeline(cfg)
    });
    let audit = AuditStore::open(&cfg.data_dir)?;

    let target = path.to_path_buf();
    let handle = tokio::runtime::Handle::current();
    let kb_for_task = kb.clone();
    let report_res = tokio::task::spawn_blocking(move || {
        handle.block_on(pipeline.ingest_path(&target, kb_for_task.as_ref()))
    })
    .await
    .map_err(|e| sovereign_types::SovereignError::Internal(format!("ingest task failed: {e}")))?;

    if let Some(svc) = llm {
        svc.coordinator.shutdown().await;
    }
    let report = report_res?;

    let _ = audit.append(serde_json::json!({
        "kind": "cli_ingest",
        "path": path.to_string_lossy(),
        "ingested_docs": report.ingested_docs,
        "requires_review_count": report.requires_review_count,
        "failed_count": report.failed_files.len(),
    }))?;

    println!(
        "{}",
        format_ingest_summary(
            report.ingested_docs,
            report.requires_review_count,
            &report.failed_files
        )
    );
    for warn in &report.warnings {
        println!(
            "  WARN [{}] {}: {}",
            warn.code,
            warn.path.display(),
            warn.message
        );
    }

    if report.ingested_docs > 0 {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn cmd_search(cfg: &SovereignConfig, query: &str, limit: usize) -> sovereign_types::Result<()> {
    let kb = open_kb_store(cfg)?;
    let hits = kb.search(query, limit)?;
    if hits.is_empty() {
        println!("No matching chunks found for '{query}'.");
        return Ok(());
    }

    for (idx, hit) in hits.iter().enumerate() {
        let page_str = match hit.page {
            Some(p) => format!("page={p}"),
            None => "page=none".to_owned(),
        };
        let review_flag = if hit.requires_review {
            " [NEEDS_REVIEW]"
        } else {
            ""
        };
        println!(
            "[{}] {} ({}) score={:.4}{}\n{}",
            idx + 1,
            hit.source_path,
            page_str,
            hit.score,
            review_flag,
            hit.text.trim()
        );
    }
    Ok(())
}

fn cmd_audit_verify(cfg: &SovereignConfig) -> ExitCode {
    let audit = match AuditStore::open(&cfg.data_dir) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("Audit store open error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let result = audit.verify();
    if result.ok {
        println!(
            "Audit chain OK ({} event(s) verified)",
            result.checked_events
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "Audit verification error after {} event(s): {}",
            result.checked_events,
            result.error.as_deref().unwrap_or("unknown mismatch")
        );
        ExitCode::FAILURE
    }
}

async fn cmd_status(cfg: &SovereignConfig, watch: bool) -> sovereign_types::Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| sovereign_types::SovereignError::Internal(format!("http client init: {e}")))?;
    let base = format!("http://{}:{}", cfg.bind_host, cfg.port);

    loop {
        let token = std::fs::read_to_string(cfg.token_path())
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        match token {
            Some(tok) => {
                let resp = client
                    .get(format!("{base}/api/status"))
                    .bearer_auth(tok)
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => {
                        let body = r.text().await.unwrap_or_default();
                        println!("{body}");
                    }
                    Ok(r) => {
                        println!("daemon returned HTTP {}", r.status());
                    }
                    Err(_) => {
                        println!(
                            "daemon offline (kb_mode={}, data_dir={})",
                            cfg.kb_mode(),
                            cfg.data_dir.display()
                        );
                    }
                }
            }
            None => {
                println!(
                    "daemon offline (no token at {}, kb_mode={})",
                    cfg.token_path().display(),
                    cfg.kb_mode()
                );
            }
        }

        if !watch {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_links_all_crates() {
        assert!(!sovereign_safety::safety_stub_version().is_empty());
        assert!(!sovereign_llm::llm_stub_version().is_empty());
        assert!(!sovereign_agent::agent_stub_version().is_empty());
        assert!(!sovereign_kb::kb_stub_version().is_empty());
        assert!(!sovereign_ingest::ingest_stub_version().is_empty());
        assert!(!sovereign_office::office_stub_version().is_empty());
        assert!(!sovereign_sandbox::sandbox_stub_version().is_empty());
        assert!(!sovereign_netmon::netmon_stub_version().is_empty());
    }
}
