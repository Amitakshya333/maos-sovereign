#![forbid(unsafe_code)]

//! `sovereign` daemon & CLI entrypoint.

mod verify_pack;

use clap::{Parser, Subcommand};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::ring_cli::{run_ring_cli, RingArgs};
use sovereign::server::{format_ingest_summary, mask_tool_arguments, run_daemon};
use sovereign::services::{
    build_app_services, build_gpu_coordinator, build_ingest_pipeline,
    build_ingest_pipeline_with_vision, open_kb_store, vision_client_from_llm,
};
use sovereign::tui::{run_tui, TuiOptions};
use sovereign_agent::{run_agent_loop, AgentEvent, AgentPersona, AgentRunConfig, CancelSignal};
use sovereign_types::KbStore;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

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
    /// Manage local users and access (coworker identity).
    User {
        #[command(subcommand)]
        action: UserAction,
    },
    /// Query running daemon status (or report local offline status).
    Status(sovereign::status_cli::StatusCliArgs),
    /// Stream a chat request to an agent persona against the local GGUF runtime.
    Chat {
        /// Prompt message for the agent.
        message: String,
        /// Persona ID from bots/*.toml.
        #[arg(long, default_value = "lead")]
        bot: String,
        /// Attach workspace file(s) to the prompt.
        #[arg(long = "attach")]
        attachments: Vec<PathBuf>,
        /// Automatically approve consequential tools on non-interactive CLI runs.
        #[arg(long)]
        yes: bool,
    },
    /// Launch the interactive Mission Control Terminal UI (auto-attaches or runs embedded daemon).
    Tui {
        /// Attach to an existing daemon URL (e.g. http://127.0.0.1:7341).
        #[arg(long)]
        url: Option<String>,
        /// Override daemon Bearer token (defaults to MAOS_SOVEREIGN_TOKEN or <data_dir>/daemon.token).
        #[arg(long)]
        token: Option<String>,
        /// Override listening/target port.
        #[arg(long)]
        port: Option<u16>,
        /// Connect only; do not auto-start an embedded daemon if offline.
        #[arg(long)]
        connect_only: bool,
        /// Initial persona ID from bots/*.toml.
        #[arg(long, default_value = "lead")]
        bot: String,
        /// Automatically approve consequential tools during this TUI session.
        #[arg(long)]
        yes: bool,
        /// Matte Workstation theme (dark, light, high-contrast).
        #[arg(long)]
        theme: Option<String>,
        /// Force ASCII-only rules and glyphs (fallback for non-UTF-8 terminals).
        #[arg(long)]
        ascii: bool,
        /// Disable ANSI colors in the TUI shell.
        #[arg(long)]
        no_color: bool,
        /// Replace animated spinners with static `~` glyphs.
        #[arg(long)]
        reduced_motion: bool,
        /// Ring terminal bell when an approval arrives while unfocused.
        #[arg(long)]
        bell: bool,
        /// Launch the legacy 8-tab console TUI instead of the ratatui Mission Control shell.
        #[arg(long)]
        classic: bool,
        /// Hidden developer shot mode (debug builds only): `--shot <room> <W>x<H>`.
        #[cfg(debug_assertions)]
        #[arg(long, hide = true, num_args = 2, value_names = ["ROOM", "SIZE"])]
        shot: Option<Vec<String>>,
    },
    /// Verify model pack or configured asset integrity (size + SHA-256) via ShaCacheStore.
    VerifyPack {
        /// Path to a model pack directory containing pack-manifest.json or SHA256SUMS.txt.
        #[arg(long)]
        pack_dir: Option<PathBuf>,
        /// Path to an explicit pack-manifest.json or SHA256SUMS.txt file.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Emit machine-readable JSON verification report.
        #[arg(long)]
        json: bool,
    },
    /// Run the MAOS Ring autonomous agent (plan, act, approve, undo) against the local daemon.
    Ring(RingArgs),
    /// MAOS Dive: run/stop/eval computer-use runs against the local daemon.
    Dive(sovereign::dive_cli::DiveArgs),
    /// List and load local LLM models.
    Models(sovereign::core_cli::ModelsCliArgs),
    /// Inspect, search, and ingest into the local knowledge base.
    Kb(sovereign::core_cli::KbCliArgs),
    /// List and decide pending approvals (strict/email_send fails closed without TTY).
    Approvals(sovereign::core_cli::ApprovalsCliArgs),
    /// List, preview, and download generated artifacts.
    Artifacts(sovereign::core_cli::ArtifactsCliArgs),
    /// Inspect the local network monitor snapshot.
    Netmon(sovereign::core_cli::NetmonCliArgs),
    /// Manage saved chat sessions.
    Sessions(sovereign::core_cli::SessionsCliArgs),
    /// View and update terminal preferences (terminal_prefs.json).
    Prefs(sovereign::core_cli::PrefsCliArgs),
    /// List available coworker personas.
    Bots(sovereign::core_cli::BotsCliArgs),
    /// Code workspace sessions, files, search, edits, and event streaming.
    Code(sovereign::code_cli::CodeCliArgs),
    /// Company Vault sources, digests, notes, graph, calendar, and search.
    Vault(sovereign::vault_cli::VaultCliArgs),
    /// Onboarding discovery status, profiling, drafting, confirm, and baselines.
    Discovery(sovereign::vault_cli::DiscoveryCliArgs),
    /// Manage scheduled coworker routines.
    Routines(sovereign::workspace_cli::RoutinesCliArgs),
    /// Review and resolve Inbox items and daily briefs.
    Inbox(sovereign::workspace_cli::InboxCliArgs),
    /// Inspect local mail messages, accounts, and peers.
    Mail(sovereign::workspace_cli::MailCliArgs),
    /// Manage local contacts.
    Contacts(sovereign::workspace_cli::ContactsCliArgs),
    /// Inspect and undo coworker memory entries.
    Memory(sovereign::workspace_cli::MemoryCliArgs),
}

#[derive(Debug, Subcommand)]
enum AuditAction {
    /// Verify the SHA-256 hash chain and tail head of audit.jsonl.
    Verify,
}

#[derive(Debug, Subcommand)]
enum UserAction {
    /// Add a user with groups and clearances (prints a one-time bearer token).
    Add {
        /// Display name for the new user.
        #[arg(long)]
        name: Option<String>,
        /// Explicit user id (default usr_<random>).
        #[arg(long)]
        user_id: Option<String>,
        /// Comma-separated access scopes (e.g. ops,finance).
        #[arg(long, value_delimiter = ',')]
        groups: Vec<String>,
        /// Comma-separated clearances (e.g. confidential,pii).
        #[arg(long, value_delimiter = ',')]
        clear: Vec<String>,
        /// Optional mailbox email address to provision in ring_mail_accounts.
        #[arg(long)]
        email: Option<String>,
        /// Optional SMTP authentication username (used when --email is provided).
        #[arg(long)]
        smtp_username: Option<String>,
    },
    /// Bind or update a user's mailbox account in ring_mail_accounts.
    MailSet {
        /// Target user id (e.g. usr_... or local:<name>).
        #[arg(long)]
        user: String,
        /// Sender/mailbox email address for this user.
        #[arg(long)]
        email: String,
        /// Display name for mail headers (defaults to user record display_name or user id).
        #[arg(long)]
        display_name: Option<String>,
        /// Optional SMTP authentication username.
        #[arg(long)]
        smtp_username: Option<String>,
        /// Disable this mail account instead of enabling it.
        #[arg(long)]
        disabled: bool,
    },
}

fn main() -> ExitCode {
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Runtime error: {err}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(Box::pin(async_main()))
}

async fn async_main() -> ExitCode {
    let cli = Cli::parse();
    let explicit_config = cli.config.is_some();

    let Some(command) = cli.command else {
        let _cfg = match SovereignConfig::load(cli.config.as_deref(), cli.data_dir.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("Configuration error: {err}");
                return ExitCode::from(2);
            }
        };
        println!(
            "sovereign {} (use `sovereign tui`, `daemon`, `ingest`, `search`, `audit verify`, `verify-pack`, `status`, `user add`, or `--help`)",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    };

    if let Commands::VerifyPack {
        pack_dir,
        manifest,
        json,
    } = command
    {
        let pack_only = (pack_dir.is_some() || manifest.is_some()) && !explicit_config;
        if pack_only {
            let data_dir = match SovereignConfig::resolve_data_dir(
                cli.config.as_deref(),
                cli.data_dir.as_deref(),
            ) {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("Configuration error: {err}");
                    return ExitCode::from(2);
                }
            };
            return verify_pack::run_verify_pack(
                None,
                &data_dir,
                false,
                &verify_pack::VerifyPackArgs {
                    pack_dir,
                    manifest,
                    json,
                },
            );
        }
        let cfg = match SovereignConfig::load(cli.config.as_deref(), cli.data_dir.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("Configuration error: {err}");
                return ExitCode::from(2);
            }
        };
        return verify_pack::run_verify_pack(
            Some(&cfg),
            &cfg.data_dir,
            explicit_config,
            &verify_pack::VerifyPackArgs {
                pack_dir,
                manifest,
                json,
            },
        );
    }

    let cfg = match SovereignConfig::load(cli.config.as_deref(), cli.data_dir.as_deref()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            return ExitCode::from(2);
        }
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
        Commands::User { action } => match action {
            UserAction::Add {
                name,
                user_id,
                groups,
                clear,
                email,
                smtp_username,
            } => match cmd_user_add(&cfg, name, user_id, groups, clear, email, smtp_username) {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("User error: {err}");
                    ExitCode::FAILURE
                }
            },
            UserAction::MailSet {
                user,
                email,
                display_name,
                smtp_username,
                disabled,
            } => match cmd_user_mail_set(
                &cfg,
                &user,
                &email,
                display_name.as_deref(),
                smtp_username.as_deref(),
                !disabled,
            ) {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("User error: {err}");
                    ExitCode::FAILURE
                }
            },
        },
        Commands::Status(args) => sovereign::status_cli::run_status_cli(&cfg, args).await,
        Commands::Chat {
            message,
            bot,
            attachments,
            yes,
        } => match cmd_chat(&cfg, &bot, &message, &attachments, yes).await {
            Ok(code) => code,
            Err(err) => {
                eprintln!("Chat error: {err}");
                ExitCode::FAILURE
            }
        },
        Commands::Tui {
            url,
            token,
            port,
            connect_only,
            bot,
            yes,
            theme,
            ascii,
            no_color,
            reduced_motion,
            bell,
            classic,
            #[cfg(debug_assertions)]
            shot,
        } => {
            #[cfg(debug_assertions)]
            if let Some(args) = shot {
                let parsed_theme = match theme.as_deref() {
                    Some(raw) => match sovereign::tui::shell::ThemeId::parse(raw) {
                        Some(id) => id,
                        None => {
                            eprintln!(
                                "Invalid --theme '{raw}': expected dark, light, or high-contrast"
                            );
                            return ExitCode::from(sovereign::cli_output::EXIT_USAGE);
                        }
                    },
                    None => sovereign::tui::shell::ThemeId::Dark,
                };
                let (room_name, size_raw) = (args[0].as_str(), args[1].as_str());
                let Some((w, h)) = sovereign::tui::desk::shot::parse_size(size_raw) else {
                    eprintln!("Invalid --shot size '{size_raw}': expected <W>x<H>");
                    return ExitCode::from(sovereign::cli_output::EXIT_USAGE);
                };
                let color = if no_color {
                    sovereign::tui::shell::ColorMode::NoColor
                } else {
                    sovereign::tui::shell::ColorMode::TrueColor
                };
                return match sovereign::tui::desk::shot::render_shot(
                    room_name,
                    w,
                    h,
                    parsed_theme,
                    color,
                    ascii,
                ) {
                    Ok(frame) => {
                        print!("{frame}");
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        eprintln!("Shot error: {err}");
                        ExitCode::from(sovereign::cli_output::EXIT_USAGE)
                    }
                };
            }
            if classic {
                let opts = TuiOptions {
                    url,
                    token,
                    port,
                    connect_only,
                    bot,
                    auto_approve: yes,
                };
                match run_tui(cfg, opts).await {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        eprintln!("TUI error: {err}");
                        ExitCode::FAILURE
                    }
                }
            } else {
                let parsed_theme = match theme.as_deref() {
                    Some(raw) => match sovereign::tui::shell::ThemeId::parse(raw) {
                        Some(id) => Some(id),
                        None => {
                            eprintln!(
                                "Invalid --theme '{raw}': expected dark, light, or high-contrast"
                            );
                            return ExitCode::from(sovereign::cli_output::EXIT_USAGE);
                        }
                    },
                    None => None,
                };
                let opts = sovereign::tui::shell::ShellOptions {
                    base_url: url,
                    token,
                    port,
                    connect_only,
                    theme: parsed_theme.unwrap_or_default(),
                    theme_explicit: parsed_theme.is_some(),
                    no_color,
                    no_unicode: ascii,
                    reduced_motion,
                    bell_on_approval: bell,
                    dry_run: false,
                    bot: (!bot.trim().is_empty()).then_some(bot),
                    auto_approve_safe: yes,
                };
                let res = if std::env::var("MAOS_DESK").as_deref() == Ok("1") {
                    Box::pin(sovereign::tui::desk::run_desk(cfg, opts)).await
                } else {
                    Box::pin(sovereign::tui::shell::run_tui_shell(cfg, opts)).await
                };
                match res {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        eprintln!("TUI error: {err}");
                        ExitCode::FAILURE
                    }
                }
            }
        }
        Commands::Ring(args) => run_ring_cli(cfg, args).await,
        Commands::Dive(args) => sovereign::dive_cli::run_dive_cli(cfg, args).await,
        Commands::Models(args) => sovereign::core_cli::run_models_cli(&cfg, args).await,
        Commands::Kb(args) => sovereign::core_cli::run_kb_cli(&cfg, args).await,
        Commands::Approvals(args) => sovereign::core_cli::run_approvals_cli(&cfg, args).await,
        Commands::Artifacts(args) => sovereign::core_cli::run_artifacts_cli(&cfg, args).await,
        Commands::Netmon(args) => sovereign::core_cli::run_netmon_cli(&cfg, args).await,
        Commands::Sessions(args) => sovereign::core_cli::run_sessions_cli(&cfg, args).await,
        Commands::Prefs(args) => sovereign::core_cli::run_prefs_cli(&cfg, args).await,
        Commands::Bots(args) => sovereign::core_cli::run_bots_cli(&cfg, args).await,
        Commands::Code(args) => sovereign::code_cli::run_code_cli(&cfg, args).await,
        Commands::Vault(args) => sovereign::vault_cli::run_vault_cli(&cfg, args).await,
        Commands::Discovery(args) => sovereign::vault_cli::run_discovery_cli(&cfg, args).await,
        Commands::Routines(args) => sovereign::workspace_cli::run_routines_cli(&cfg, args).await,
        Commands::Inbox(args) => sovereign::workspace_cli::run_inbox_cli(&cfg, args).await,
        Commands::Mail(args) => sovereign::workspace_cli::run_mail_cli(&cfg, args).await,
        Commands::Contacts(args) => sovereign::workspace_cli::run_contacts_cli(&cfg, args).await,
        Commands::Memory(args) => sovereign::workspace_cli::run_memory_cli(&cfg, args).await,
        Commands::VerifyPack { .. } => unreachable!("handled above"),
    }
}

async fn cmd_daemon(
    cfg: SovereignConfig,
    lan: bool,
    port: Option<u16>,
) -> sovereign_types::Result<()> {
    let audit = Arc::new(AuditStore::open(&cfg.data_dir)?);
    let services = build_app_services(&cfg, audit, None)?;
    run_daemon(cfg, lan, port, services).await
}

async fn cmd_chat(
    cfg: &SovereignConfig,
    bot_id: &str,
    message: &str,
    attachments: &[PathBuf],
    auto_approve: bool,
) -> sovereign_types::Result<ExitCode> {
    let audit = Arc::new(AuditStore::open(&cfg.data_dir)?);
    let services = build_app_services(cfg, Arc::clone(&audit), None)?;
    let Some(llm) = services.agent_llm.clone() else {
        eprintln!(
            "Error (unavailable): local LLM runtime is not configured (set [runtime] & [models] in sovereign.toml)"
        );
        return Ok(ExitCode::FAILURE);
    };

    let persona = if let Some(found) = services.personas.iter().find(|p| p.id == bot_id) {
        found.clone()
    } else if bot_id == "lead" && services.personas.is_empty() {
        AgentPersona::default()
    } else {
        if let Some(gpu) = services.gpu {
            gpu.shutdown().await;
        }
        eprintln!("Unknown bot persona '{bot_id}'");
        return Ok(ExitCode::FAILURE);
    };

    let mut run_cfg = AgentRunConfig::new(persona, message);
    run_cfg.attachments = attachments
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    run_cfg.approval_timeout = services.approval_timeout;
    run_cfg.context_token_budget = (cfg.runtime_context_size as usize)
        .saturating_sub(2048)
        .max(1024);

    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancelSignal::new();
    let approvals = Arc::clone(&services.approvals);
    let loop_handle = tokio::spawn(run_agent_loop(
        run_cfg,
        llm,
        services.tool_deps,
        Arc::clone(&approvals),
        audit,
        event_tx,
        cancel,
    ));

    let mut exit_code = ExitCode::SUCCESS;
    let mut streamed_text = false;
    while let Some(ev) = event_rx.recv().await {
        match ev {
            AgentEvent::Thinking { delta } => {
                eprint!("{delta}");
                let _ = std::io::stderr().flush();
            }
            AgentEvent::Token { delta } => {
                print!("{delta}");
                let _ = std::io::stdout().flush();
                streamed_text = true;
            }
            AgentEvent::ToolCall(tc) => {
                if streamed_text {
                    println!();
                    streamed_text = false;
                }
                eprintln!("[tool] {} {}", tc.name, mask_tool_arguments(&tc.arguments));
            }
            AgentEvent::ToolResult {
                name, ok, output, ..
            } => {
                let preview: String = output.chars().take(300).collect();
                eprintln!("[tool-result] {name} ok={ok} {preview}");
            }
            AgentEvent::ApprovalRequired(req) => {
                if auto_approve {
                    eprintln!("[approval:auto] {} ({}) id={}", req.tool, req.risk, req.id);
                    let _ = approvals.resolve(&req.id, true);
                } else {
                    eprint!(
                        "[approval required] {} (risk={}) args={} Approve? [y/N]: ",
                        req.tool, req.risk, req.args
                    );
                    let _ = std::io::stderr().flush();
                    let approvals_clone = Arc::clone(&approvals);
                    let id_clone = req.id.clone();
                    tokio::spawn(async move {
                        let allow = tokio::task::spawn_blocking(|| {
                            let stdin = std::io::stdin();
                            let mut line = String::new();
                            stdin
                                .lock()
                                .read_line(&mut line)
                                .map(|_| {
                                    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
                                })
                                .unwrap_or(false)
                        })
                        .await
                        .unwrap_or(false);
                        let _ = approvals_clone.resolve(&id_clone, allow);
                    });
                }
            }
            AgentEvent::Artifact(art) => {
                eprintln!(
                    "[artifact] id={} kind={:?} path={}",
                    art.id, art.kind, art.path
                );
            }
            AgentEvent::Done {
                summary,
                model_used,
                audit_seq,
            } => {
                if streamed_text {
                    println!();
                } else if !summary.is_empty() {
                    println!("{summary}");
                }
                eprintln!("[done] model={model_used} audit_seq={audit_seq}");
            }
            AgentEvent::Error { code, message } => {
                if streamed_text {
                    println!();
                }
                eprintln!("[error:{code}] {message}");
                exit_code = ExitCode::FAILURE;
            }
        }
    }

    let _ = loop_handle.await;
    if let Some(gpu) = services.gpu {
        gpu.shutdown().await;
    }
    Ok(exit_code)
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
    let audit = AuditStore::open(&cfg.data_dir)?;
    let mut deny_roots = vec![cfg.data_dir.clone()];
    if let Some(key_parent) = audit.key_path().parent() {
        deny_roots.push(key_parent.to_path_buf());
    }
    let pipeline = Arc::new(
        if vision.is_some() {
            build_ingest_pipeline_with_vision(cfg, vision)
        } else {
            build_ingest_pipeline(cfg)
        }
        .with_deny_roots(deny_roots),
    );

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

fn cmd_user_add(
    cfg: &SovereignConfig,
    name: Option<String>,
    user_id: Option<String>,
    groups: Vec<String>,
    clear: Vec<String>,
    email: Option<String>,
    smtp_username: Option<String>,
) -> sovereign_types::Result<ExitCode> {
    let validated_email = email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            sovereign_agent::ring::parse_strict_email_address(raw)
                .map(|(addr, _)| addr)
                .map_err(|e| e.to_sovereign_error())
        })
        .transpose()?;

    let created = sovereign::services::run_user_add(
        cfg,
        sovereign::services::UserAddSpec {
            user_id,
            display_name: name,
            groups,
            clearances: clear,
        },
    )?;

    if let Some(ref addr) = validated_email {
        let store = sovereign_agent::ring::RingStore::open(
            sovereign_kb::vault::UserStore::ring_db_path(&cfg.data_dir),
        )
        .map_err(|e| e.to_sovereign_error())?;
        store
            .upsert_mail_account(
                &created.user_id,
                addr,
                &created.display_name,
                smtp_username.as_deref().unwrap_or(""),
                true,
            )
            .map_err(|e| e.to_sovereign_error())?;
    }

    println!("user_id: {}", created.user_id);
    println!("display_name: {}", created.display_name);
    println!("groups: {}", created.groups.join(","));
    println!("clearances: {}", created.clearances.join(","));
    if let Some(ref addr) = validated_email {
        println!("email: {addr}");
    }
    println!("token: {}", created.token);
    println!("(token printed once; store it now)");
    Ok(ExitCode::SUCCESS)
}

fn cmd_user_mail_set(
    cfg: &SovereignConfig,
    user_id: &str,
    email: &str,
    display_name: Option<&str>,
    smtp_username: Option<&str>,
    enabled: bool,
) -> sovereign_types::Result<ExitCode> {
    let uid = user_id.trim();
    if uid.is_empty() || uid.len() > 128 || uid.bytes().any(|b| b.is_ascii_control()) {
        return Err(sovereign_types::SovereignError::InvalidInput(
            "user id must be 1..=128 non-control characters".to_owned(),
        ));
    }
    let db_path = sovereign_kb::vault::UserStore::ring_db_path(&cfg.data_dir);
    let resolved_display_name = match display_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_owned(),
        None => {
            let users = sovereign_kb::vault::UserStore::open(&db_path)?;
            users
                .find_by_id(uid)?
                .map(|u| u.display_name)
                .unwrap_or_else(|| uid.to_owned())
        }
    };
    let store =
        sovereign_agent::ring::RingStore::open(&db_path).map_err(|e| e.to_sovereign_error())?;
    store
        .upsert_mail_account(
            uid,
            email,
            &resolved_display_name,
            smtp_username.unwrap_or(""),
            enabled,
        )
        .map_err(|e| e.to_sovereign_error())?;
    let account = store
        .get_mail_account(uid)
        .map_err(|e| e.to_sovereign_error())?
        .ok_or_else(|| {
            sovereign_types::SovereignError::Internal("mail account missing after upsert".to_owned())
        })?;

    let audit = AuditStore::open(&cfg.data_dir)?;
    audit.append(serde_json::json!({
        "kind": "user_mail_set",
        "user_id": account.user_id,
        "email_address": account.email_address,
        "display_name": account.display_name,
        "enabled": account.enabled,
        "by": sovereign::services::workstation_user_id(),
    }))?;

    println!("user_id: {}", account.user_id);
    println!("email: {}", account.email_address);
    println!("display_name: {}", account.display_name);
    println!("smtp_username: {}", account.smtp_username);
    println!("enabled: {}", account.enabled);
    Ok(ExitCode::SUCCESS)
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
    let result = sovereign_safety::verify_audit_dir(&cfg.data_dir);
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

#[cfg(test)]
mod audit_cli_tests {
    use super::*;

    #[test]
    fn audit_verify_works_while_daemon_holds_writer_lock() {
        let root = std::env::temp_dir().join(format!(
            "sovereign-audit-cli-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("sovereign.toml");
        std::fs::write(
            &config_path,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&config_path), None).unwrap();
        let daemon_audit = AuditStore::open(&cfg.data_dir).unwrap();
        assert_eq!(cmd_audit_verify(&cfg), ExitCode::SUCCESS);
        drop(daemon_audit);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn cli_parses_user_mail_and_ring_mail_subcommands() {
        let parsed_add = Cli::try_parse_from([
            "sovereign",
            "user",
            "add",
            "--user-id",
            "usr_priya",
            "--name",
            "Priya",
            "--email",
            "priya@maos.local",
            "--smtp-username",
            "priya",
        ])
        .unwrap();
        assert!(matches!(
            parsed_add.command,
            Some(Commands::User {
                action: UserAction::Add { .. }
            })
        ));

        let parsed_set = Cli::try_parse_from([
            "sovereign",
            "user",
            "mail-set",
            "--user",
            "usr_priya",
            "--email",
            "priya@maos.local",
            "--display-name",
            "Priya Nair",
            "--smtp-username",
            "priya",
        ])
        .unwrap();
        assert!(matches!(
            parsed_set.command,
            Some(Commands::User {
                action: UserAction::MailSet { .. }
            })
        ));

        let parsed_pw = Cli::try_parse_from([
            "sovereign",
            "ring",
            "mail-password",
            "--user",
            "usr_priya",
            "--stdin",
        ])
        .unwrap();
        assert!(matches!(parsed_pw.command, Some(Commands::Ring(_))));

        let parsed_doc =
            Cli::try_parse_from(["sovereign", "ring", "mail-doctor", "--user", "usr_priya"])
                .unwrap();
        assert!(matches!(parsed_doc.command, Some(Commands::Ring(_))));
    }

    #[test]
    fn user_add_with_email_and_mail_set_persist_to_ring_mail_accounts() {
        let root = std::env::temp_dir().join(format!(
            "sovereign-user-mail-cli-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("sovereign.toml");
        std::fs::write(
            &config_path,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&config_path), None).unwrap();

        let code = cmd_user_add(
            &cfg,
            Some("Priya Nair".to_owned()),
            Some("usr_priya".to_owned()),
            vec!["ops".to_owned()],
            vec!["internal".to_owned()],
            Some("priya@maos.local".to_owned()),
            Some("priya".to_owned()),
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);

        let store = sovereign_agent::ring::RingStore::open(
            sovereign_kb::vault::UserStore::ring_db_path(&cfg.data_dir),
        )
        .unwrap();
        let acct = store.get_mail_account("usr_priya").unwrap().unwrap();
        assert_eq!(acct.email_address, "priya@maos.local");
        assert_eq!(acct.display_name, "Priya Nair");
        assert_eq!(acct.smtp_username, "priya");
        assert!(acct.enabled);

        let code2 = cmd_user_mail_set(
            &cfg,
            "usr_priya",
            "priya.nair@maos.local",
            None,
            Some("priya.nair"),
            true,
        )
        .unwrap();
        assert_eq!(code2, ExitCode::SUCCESS);
        let updated = store.get_mail_account("usr_priya").unwrap().unwrap();
        assert_eq!(updated.email_address, "priya.nair@maos.local");
        assert_eq!(updated.display_name, "Priya Nair");
        assert_eq!(updated.smtp_username, "priya.nair");
        assert!(updated.enabled);

        let _ = std::fs::remove_dir_all(root);
    }
}
