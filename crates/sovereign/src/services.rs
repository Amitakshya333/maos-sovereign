use crate::audit::AuditStore;
use crate::bots::{load_agent_personas, load_ring_bots, BotPublic};
use crate::config::{find_git_metadata, SovereignConfig, VaultConfig};
use crate::ring_extract::RingExtract;
use crate::ring_mail::{
    spawn_relay_retry_loop, HybridMailBackend, LettreTransport, MailpitReader, MailpitSupervisor,
};
use crate::server::{generate_session_token, AppServices};
use sovereign_agent::ring::{
    load_recipes_dir, CallerResolver, DocExtractor, LocalFileHost, MailPolicyConfig, MailReader,
    MailTransport, RingExecutorMode, RingRoots, RingRuntime, RingRuntimeConfig, RingStore,
    RoleTemplateGlossary,
};
use sovereign_agent::{
    AgentAuditSink, AgentCaller, AgentLlm, ApprovalHub, ArtifactRegistry, CompanyVaultBackend,
    CoordinatorAgentLlm, ToolDependencies, DEFAULT_APPROVAL_TIMEOUT,
};
use sovereign_ingest::{
    install_ocr_ort_environment, IngestPipeline, OarOcrConfig, OarOcrEngine, PdfExtractor,
    PdfiumExtractor,
};
use sovereign_kb::{
    shared_ort_environment,
    vault::{
        apply_retention_now, build_brief, load_label_packs, local_today_ymd, past_local_hhmm,
        poll_drop_dir_as, rebuild_hourly, run_digest, scan_watched_dir_as, AuditSink, Caller,
        FactQuery, NewSource, NewUser, RecordQuery, RetentionReport, SeriesQuery, UserStore,
        VaultDb,
    },
    OnnxMiniLmEmbedder, SqliteKbStore,
};
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, LlamaServerSupervisor, LlmRuntimeConfig,
    SovereignVisionClient, SystemVramProbe, VramProbe,
};
use sovereign_office::SovereignOfficeWriter;
use sovereign_safety::default_mail_secret_path;
use sovereign_sandbox::{sweep_stale_sandbox_state, SovereignSandbox};
use sovereign_types::{
    ChatMessage, KbHit, ModelRole, OcrEngine, Result, SovereignError, VisionClient,
};
use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Bundled local GPU coordinator plus capability flags parsed from `sovereign.toml`.
pub struct LlmServices {
    pub coordinator: Arc<GpuCoordinator>,
    pub has_vision: bool,
}

/// Ensure ONNX Runtime initializes once and is shared cleanly across `sovereign-kb` and `oar-ocr`.
fn ensure_shared_ort_env() {
    if let Ok(env) = shared_ort_environment() {
        let _ = install_ocr_ort_environment(env.clone());
    }
}

fn ingest_deny_roots(data_dir: &Path, key_path: &Path) -> Vec<PathBuf> {
    let mut roots = vec![data_dir.to_path_buf()];
    if let Some(parent) = key_path.parent() {
        roots.push(parent.to_path_buf());
    }
    roots
}

fn agent_deny_roots(cfg: &SovereignConfig, ingest_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = ingest_roots.to_vec();
    roots.extend([
        cfg.web_gui_dist.clone(),
        cfg.bots_dir.clone(),
        cfg.ring.recipes_dir.clone(),
        cfg.templates_dir.clone(),
    ]);
    roots.extend(cfg.config_path.iter().cloned());
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let cwd = std::env::current_dir().ok();
    roots.extend(exe_dir.iter().cloned());
    for anchor in [
        cfg.config_path.as_deref().and_then(Path::parent),
        exe_dir.as_deref(),
        cwd.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(git_dir) = find_git_metadata(anchor) {
            if !roots.contains(&git_dir) {
                roots.push(git_dir);
            }
        }
    }
    roots
}

/// Open `<data_dir>/kb.sqlite` with `SqliteKbStore` and configured embedding paths.
pub fn open_kb_store(cfg: &SovereignConfig) -> Result<Arc<SqliteKbStore>> {
    ensure_shared_ort_env();
    let label_packs = load_label_packs(&cfg.vault.label_packs_dir, &cfg.vault.label_packs)?;
    let store = SqliteKbStore::open(cfg.kb_db_path())?
        .with_fts_weight(cfg.embeddings_fts_weight)
        .with_label_packs(label_packs);
    let store = if let Some(ref model_path) = cfg.embeddings_onnx_path {
        let tok_path = cfg.resolved_embeddings_tokenizer_path();
        store.with_embedder(Arc::new(OnnxMiniLmEmbedder::new(
            Some(model_path.clone()),
            tok_path,
        )))
    } else {
        store
    };
    Ok(Arc::new(store))
}

/// Build an [`IngestPipeline`] from configured PDFium and PP-OCRv5 asset paths (no VLM).
pub fn build_ingest_pipeline(cfg: &SovereignConfig) -> IngestPipeline {
    build_ingest_pipeline_with_vision(cfg, None)
}

/// Build an [`IngestPipeline`] with optional PDFium, PP-OCRv5 ONNX, and VLM [`VisionClient`].
///
/// Missing or unloadable external binaries degrade cleanly to `None` with a warning log,
/// preserving UTF-8 text ingestion while failing closed (`Unavailable`) only for PDF/image
/// files requiring the missing extractor.
pub fn build_ingest_pipeline_with_vision(
    cfg: &SovereignConfig,
    vision: Option<Arc<dyn VisionClient>>,
) -> IngestPipeline {
    let pdf = build_optional_pdf(cfg);
    let ocr = build_optional_ocr(cfg);
    IngestPipeline::new()
        .with_optional_pdf(pdf)
        .with_optional_ocr(ocr)
        .with_optional_vision(vision)
}

/// Build an optional [`GpuCoordinator`] from `sovereign.toml` `[runtime]` and `[models]`.
///
/// Returns `None` without error when no `sovereign.toml` was loaded, `[runtime]` omits
/// `llama_server_bin`, the binary path is missing, or no GGUF models are registered.
pub fn build_gpu_coordinator(cfg: &SovereignConfig) -> Option<LlmServices> {
    let config_path = cfg.config_path.as_ref()?;
    let llm_cfg = match LlmRuntimeConfig::from_toml_file(config_path, Some(&cfg.data_dir)) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                path = %config_path.display(),
                error = %err,
                "failed parsing LLM runtime config; GPU coordinator disabled"
            );
            return None;
        }
    };

    let Some(ref bin_path) = llm_cfg.llama_server_bin else {
        tracing::info!("runtime.llama_server_bin not configured; GPU coordinator disabled");
        return None;
    };
    if !bin_path.is_file() {
        tracing::warn!(
            path = %bin_path.display(),
            "llama-server binary not found; GPU coordinator disabled"
        );
        return None;
    }

    let has_vision = llm_cfg.registry.vision.is_some();
    let has_any_model = llm_cfg.registry.code.is_some()
        || llm_cfg.registry.reasoning.is_some()
        || has_vision
        || !llm_cfg.registry.extra.is_empty();
    if !has_any_model {
        tracing::info!("no [models.*] configured; GPU coordinator disabled");
        return None;
    }

    let registry = llm_cfg.registry.clone();
    let code_ctx_window = llm_cfg.code_context_window;
    let vram_probe: Arc<dyn VramProbe> = Arc::new(SystemVramProbe::default());
    let supervisor = Arc::new(LlamaServerSupervisor::with_vram_probe(
        llm_cfg,
        Arc::clone(&vram_probe),
    ));
    Some(LlmServices {
        coordinator: GpuCoordinator::new_with_vram(
            registry,
            supervisor,
            code_ctx_window,
            vram_probe,
        ),
        has_vision,
    })
}

/// Attach [`SovereignVisionClient`] to [`IngestPipeline`] when a vision model is registered.
pub fn vision_client_from_llm(llm: Option<&LlmServices>) -> Option<Arc<dyn VisionClient>> {
    let svc = llm?;
    if !svc.has_vision {
        return None;
    }
    Some(Arc::new(SovereignVisionClient::new(Arc::clone(
        &svc.coordinator,
    ))))
}

// Construct complete daemon [`AppServices`] cleanly shared by `sovereign daemon` and tests.
// --- CW-11 company vault backend + caller resolver ---

/// Convert a vault [`Caller`] into the agent-plane [`AgentCaller`].
pub fn agent_caller_from_caller(caller: &Caller) -> AgentCaller {
    AgentCaller {
        user_id: caller.user_id.clone(),
        groups: caller.groups.clone(),
        clearances: caller.clearances.clone(),
        is_admin: caller.is_admin(),
    }
}

fn vault_caller_from_agent(caller: &AgentCaller) -> Caller {
    Caller::new(
        &caller.user_id,
        caller.groups.clone(),
        caller.clearances.clone(),
    )
}

/// Bare entity ids match any `|`-joined composite segment (exact keys match
/// too); ids already containing `|` match exactly.
fn entity_matches(row_entity: &str, filter: &str) -> bool {
    row_entity == filter
        || (!filter.contains('|') && row_entity.split('|').any(|seg| seg == filter))
}

/// Fail-closed [`CompanyVaultBackend`] wired by the daemon: Caller-filtered
/// KB search plus vault reads. Without an open vault every vault-backed
/// tool reports unavailable instead of leaking across scopes.
pub struct DaemonCompanyVault {
    kb: Arc<SqliteKbStore>,
    vault: Option<Arc<VaultDb>>,
    notes_dir: Option<PathBuf>,
}

impl DaemonCompanyVault {
    pub fn new(kb: Arc<SqliteKbStore>, vault: Option<Arc<VaultDb>>) -> Self {
        Self {
            kb,
            vault,
            notes_dir: None,
        }
    }

    pub fn with_notes_dir(mut self, notes_dir: PathBuf) -> Self {
        self.notes_dir = Some(notes_dir);
        self
    }

    fn vault(&self) -> Result<Arc<VaultDb>> {
        self.vault.clone().ok_or_else(|| {
            SovereignError::Unavailable("company vault unavailable (vault disabled)".into())
        })
    }
}

impl CompanyVaultBackend for DaemonCompanyVault {
    fn is_available(&self) -> bool {
        self.vault.is_some()
    }

    fn kb_search_as(
        &self,
        caller: &AgentCaller,
        query: &str,
        scope: Option<&str>,
        since: Option<&str>,
        limit: usize,
    ) -> Result<Vec<KbHit>> {
        let vc = vault_caller_from_agent(caller);
        self.kb.search_scoped_as(&vc, query, scope, since, limit)
    }

    fn company_search(
        &self,
        caller: &AgentCaller,
        query: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let notes = vault.search_notes_as(&vc, query, scope, limit)?;
        let kb_hits = self.kb.search_scoped_as(&vc, query, scope, None, limit)?;
        Ok(serde_json::json!({
            "ok": true,
            "notes": notes,
            "kb_hits": kb_hits,
            "count": notes.len() + kb_hits.len(),
        }))
    }

    fn series_query(
        &self,
        caller: &AgentCaller,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let entity = args.get("entity").and_then(|v| v.as_str());
        // Bare ids match composite segments; the SQL filter can only express
        // exact keys, so bare ids fetch a bounded window and filter in Rust
        // (post-ACL, can only remove rows).
        let bare = entity.map(|e| !e.contains('|')).unwrap_or(false);
        let rows: Vec<_> = vault
            .query_series_as(
                &vc,
                &SeriesQuery {
                    entity: if bare {
                        None
                    } else {
                        entity.map(str::to_owned)
                    },
                    metric: args
                        .get("metric")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    scope: args
                        .get("scope")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    from_ts: args
                        .get("from_ts")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    to_ts: args
                        .get("to_ts")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    limit: if bare {
                        5000
                    } else {
                        args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize
                    },
                },
            )?
            .into_iter()
            .filter(|r| entity.is_none_or(|e| entity_matches(&r.entity, e)))
            .collect();
        let nums: Vec<f64> = rows.iter().map(|r| r.val).collect();
        let sum: f64 = nums.iter().sum();
        let avg = if nums.is_empty() {
            0.0
        } else {
            sum / nums.len() as f64
        };
        let mut allowed_numbers = nums;
        allowed_numbers.push(sum);
        allowed_numbers.push(avg);
        allowed_numbers.push(rows.len() as f64);
        // Bound the payload (aggregates stay exact over all rows).
        let shown: Vec<_> = rows.iter().take(10).cloned().collect();
        Ok(serde_json::json!({
            "ok": true,
            "rows": shown,
            "count": rows.len(),
            "truncated": rows.len() > shown.len(),
            "sum": sum,
            "avg": avg,
            "allowed_numbers": allowed_numbers,
        }))
    }

    fn facts_at(
        &self,
        caller: &AgentCaller,
        subject: &str,
        date: Option<&str>,
        predicate: Option<&str>,
        scope: Option<&str>,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let facts = vault.query_facts_as(
            &vc,
            &FactQuery {
                subject: subject.to_owned(),
                predicate: predicate.map(str::to_owned),
                scope: scope.map(str::to_owned),
                as_of: date.map(str::to_owned),
            },
        )?;
        Ok(serde_json::json!({
            "ok": true,
            "subject": subject,
            "as_of": date,
            "facts": facts,
            "count": facts.len(),
        }))
    }

    fn entity_history(
        &self,
        caller: &AgentCaller,
        entity: &str,
        scope: Option<&str>,
        from_ts: Option<&str>,
        to_ts: Option<&str>,
        limit: usize,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let facts = vault.query_facts_as(
            &vc,
            &FactQuery {
                subject: entity.to_owned(),
                predicate: None,
                scope: scope.map(str::to_owned),
                as_of: None,
            },
        )?;
        let bare = !entity.contains('|');
        let series: Vec<_> = vault
            .query_series_as(
                &vc,
                &SeriesQuery {
                    entity: if bare { None } else { Some(entity.to_owned()) },
                    metric: None,
                    scope: scope.map(str::to_owned),
                    from_ts: from_ts.map(str::to_owned),
                    to_ts: to_ts.map(str::to_owned),
                    limit: if bare { 5000 } else { limit },
                },
            )?
            .into_iter()
            .filter(|r| entity_matches(&r.entity, entity))
            .collect();
        let records = vault
            .query_records_as(
                &vc,
                &RecordQuery {
                    scope: scope.map(str::to_owned),
                    from_ts: from_ts.map(str::to_owned),
                    to_ts: to_ts.map(str::to_owned),
                    limit: limit.max(200),
                },
            )?
            .into_iter()
            .filter(|r| r.row_key.contains(entity) || r.row_json.contains(entity))
            .collect::<Vec<_>>();
        let mut allowed_numbers: Vec<f64> = series.iter().map(|s| s.val).collect();
        allowed_numbers.push(facts.len() as f64);
        allowed_numbers.push(series.len() as f64);
        allowed_numbers.push(records.len() as f64);
        let fact_rows: Vec<serde_json::Value> = facts
            .iter()
            .map(|f| {
                serde_json::json!({
                    "subject": f.subject,
                    "predicate": f.predicate,
                    "object": f.object,
                    "unit": f.unit,
                    "valid_from": f.valid_from,
                    "valid_to": f.valid_to,
                })
            })
            .collect();
        let series_rows: Vec<serde_json::Value> = series
            .iter()
            .take(10)
            .map(|s| {
                serde_json::json!({
                    "entity": s.entity,
                    "metric": s.metric,
                    "ts": s.ts,
                    "val": s.val,
                    "unit": s.unit,
                })
            })
            .collect();
        let record_rows: Vec<serde_json::Value> = records
            .iter()
            .take(10)
            .map(|r| {
                serde_json::json!({
                    "row_key": r.row_key,
                    "row_json": r.row_json,
                    "ts": r.ts,
                    "scope": r.scope,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "ok": true,
            "entity": entity,
            "facts": fact_rows,
            "series": series_rows,
            "series_count": series.len(),
            "records": record_rows,
            "records_count": records.len(),
            "allowed_numbers": allowed_numbers,
        }))
    }

    fn brief_ask(
        &self,
        caller: &AgentCaller,
        date: Option<&str>,
        scope: Option<&str>,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let mut brief = build_brief(&vault, &vc, date.unwrap_or("2026-12-06"))?;
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            brief.sections.retain(|s| s.title == sc);
        }
        Ok(serde_json::json!({
            "ok": true,
            "brief": brief,
        }))
    }

    fn read_note(&self, caller: &AgentCaller, path: &str) -> Result<Option<String>> {
        let vault = self.vault()?;
        let Some(ref notes_dir) = self.notes_dir else {
            return Ok(None);
        };
        let clean = path.trim().replace('\\', "/");
        let clean = clean.trim_start_matches('/');
        if clean.is_empty() || clean.contains("..") {
            return Ok(None);
        }
        let vc = vault_caller_from_agent(caller);
        let row = match vault.get_note_as(&vc, clean)? {
            Some(r) => r,
            None => {
                let Some(resolved) = vault.resolve_wikilink_as(&vc, None, clean)? else {
                    return Ok(None);
                };
                let Some(r) = vault.get_note_as(&vc, &resolved)? else {
                    return Ok(None);
                };
                r
            }
        };
        let canon_root = std::fs::canonicalize(notes_dir).map_err(|e| {
            SovereignError::Io(format!("vault notes_dir unavailable: {e}"))
        })?;
        let candidate = canon_root.join(&row.path);
        let canon_file = match std::fs::canonicalize(&candidate) {
            Ok(p) => p,
            Err(_) => return Ok(None),
        };
        if !canon_file.starts_with(&canon_root) {
            return Err(SovereignError::PolicyDenied(format!(
                "vault note '{}' escapes notes_dir",
                row.path
            )));
        }
        let body = std::fs::read_to_string(&canon_file).map_err(|e| {
            SovereignError::Io(format!("failed reading vault note '{}': {e}", row.path))
        })?;
        Ok(Some(body))
    }

    fn compare_periods(
        &self,
        caller: &AgentCaller,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let vault = self.vault()?;
        let vc = vault_caller_from_agent(caller);
        let metric = args.get("metric").and_then(|v| v.as_str()).ok_or_else(|| {
            SovereignError::InvalidInput("compare_periods requires metric".into())
        })?;
        let entity = args
            .get("entity")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let bare = entity.as_deref().map(|e| !e.contains('|')).unwrap_or(false);
        let fetch = |from_ts: Option<String>, to_ts: Option<String>| {
            vault
                .query_series_as(
                    &vc,
                    &SeriesQuery {
                        entity: if bare { None } else { entity.clone() },
                        metric: Some(metric.to_owned()),
                        scope: scope.clone(),
                        from_ts,
                        to_ts,
                        limit: 5000,
                    },
                )
                .map(|rows| {
                    rows.into_iter()
                        .filter(|r| {
                            entity
                                .as_deref()
                                .is_none_or(|e| entity_matches(&r.entity, e))
                        })
                        .collect::<Vec<_>>()
                })
        };
        let a = fetch(
            args.get("period_a_from")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            args.get("period_a_to")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        )?;
        let b = fetch(
            args.get("period_b_from")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            args.get("period_b_to")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        )?;
        let a_sum: f64 = a.iter().map(|r| r.val).sum();
        let b_sum: f64 = b.iter().map(|r| r.val).sum();
        let a_avg = if a.is_empty() {
            0.0
        } else {
            a_sum / a.len() as f64
        };
        let b_avg = if b.is_empty() {
            0.0
        } else {
            b_sum / b.len() as f64
        };
        let delta_sum = b_sum - a_sum;
        let delta_avg = b_avg - a_avg;
        Ok(serde_json::json!({
            "ok": true,
            "period_a": { "count": a.len(), "sum": a_sum, "avg": a_avg },
            "period_b": { "count": b.len(), "sum": b_sum, "avg": b_avg },
            "delta_sum": delta_sum,
            "delta_avg": delta_avg,
            "allowed_numbers": [a.len() as f64, a_sum, a_avg, b.len() as f64, b_sum, b_avg, delta_sum, delta_avg],
        }))
    }
}

/// Resolve run owners to agent callers through `ring_users` (fail closed:
/// unknown or disabled users resolve to `None`).
pub struct DaemonCallerResolver {
    users: Arc<UserStore>,
}

impl DaemonCallerResolver {
    pub fn new(users: Arc<UserStore>) -> Self {
        Self { users }
    }
}

impl CallerResolver for DaemonCallerResolver {
    fn resolve_caller(&self, user_id: &str) -> Option<AgentCaller> {
        if user_id == workstation_user_id() {
            return Some(AgentCaller::workstation_admin(user_id));
        }
        let record = self.users.find_by_id(user_id).ok()??;
        if !record.enabled {
            return None;
        }
        let caller = record.to_caller();
        let is_admin = caller.is_admin();
        Some(AgentCaller {
            user_id: caller.user_id,
            groups: caller.groups,
            clearances: caller.clearances,
            is_admin,
        })
    }
}

pub fn build_app_services(
    cfg: &SovereignConfig,
    audit: Arc<AuditStore>,
    llm_override: Option<Arc<dyn AgentLlm>>,
) -> Result<AppServices> {
    build_app_services_with_ring_extractor(cfg, audit, llm_override, None)
}

/// Build [`AppServices`] with an optional custom Ring [`DocExtractor`] override (used by hermetic scripted eval tests).
pub fn build_app_services_with_ring_extractor(
    cfg: &SovereignConfig,
    audit: Arc<AuditStore>,
    llm_override: Option<Arc<dyn AgentLlm>>,
    ring_extractor: Option<Arc<dyn DocExtractor>>,
) -> Result<AppServices> {
    let kb = open_kb_store(cfg)?;
    let users = Arc::new(UserStore::open(UserStore::ring_db_path(&cfg.data_dir))?);
    if cfg.kb_mode() == "hybrid" && tokio::runtime::Handle::try_current().is_ok() {
        let kb_backfill = Arc::clone(&kb);
        tokio::task::spawn_blocking(move || {
            let mut total_backfilled = 0usize;
            loop {
                match kb_backfill.backfill_missing_vectors(256) {
                    Ok(0) => break,
                    Ok(n) => total_backfilled += n,
                    Err(err) => {
                        tracing::warn!(error = %err, "background KB vector backfill failed");
                        break;
                    }
                }
            }
            if total_backfilled > 0 {
                tracing::info!(
                    backfilled = total_backfilled,
                    "completed background KB vector backfill"
                );
            }
        });
    }

    let ingest_deny_roots = ingest_deny_roots(&cfg.data_dir, audit.key_path());
    let deny_roots = agent_deny_roots(cfg, &ingest_deny_roots);

    let llm_runtime = build_gpu_coordinator(cfg);
    let vision = vision_client_from_llm(llm_runtime.as_ref());
    let pipeline = Arc::new(
        build_ingest_pipeline_with_vision(cfg, vision.clone())
            .with_deny_roots(ingest_deny_roots.clone()),
    );
    let personas = load_agent_personas(&cfg.bots_dir)?;
    let ring_bots = load_ring_bots(&cfg.bots_dir)?;
    let bots: Vec<BotPublic> = personas
        .iter()
        .map(|p| {
            let rb = ring_bots.iter().find(|rb| rb.id == p.id);
            BotPublic {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                model_role: p.model_role,
                tools: p.tools.clone(),
                ring_tools: rb.map(|r| r.ring_tools.clone()).unwrap_or_default(),
                role_template: rb.map(|r| r.role_template.clone()).unwrap_or_default(),
                persona: rb.map(|r| r.persona.clone()).unwrap_or_default(),
                avatar_color: rb.map(|r| r.avatar_color.clone()).unwrap_or_default(),
                avatar_glyph: rb.map(|r| r.avatar_glyph.clone()).unwrap_or_default(),
                greeting: rb.map(|r| r.greeting.clone()).unwrap_or_default(),
            }
        })
        .collect();

    let gpu = llm_runtime.map(|l| l.coordinator);
    let agent_llm = llm_override.or_else(debug_scripted_ring_llm).or_else(|| {
        gpu.as_ref()
            .map(|coord| Arc::new(CoordinatorAgentLlm::new(Arc::clone(coord))) as Arc<dyn AgentLlm>)
    });

    let sandbox_root = cfg.data_dir.join("sandbox");
    match sweep_stale_sandbox_state(&sandbox_root, &[&cfg.workspace_root]) {
        Ok(report) if report.revoked_aces > 0 || report.removed_entries > 0 => {
            tracing::info!(
                revoked_aces = report.revoked_aces,
                removed_entries = report.removed_entries,
                "swept stale sandbox scratch state on startup"
            );
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(error = %err, "startup sandbox sweep encountered an error");
        }
    }

    let artifacts = Arc::new(ArtifactRegistry::open(&cfg.data_dir)?);
    let company_vault_db = if cfg.vault.enabled {
        match VaultDb::open(&cfg.vault.raw_db) {
            Ok(db) => Some(Arc::new(db)),
            Err(e) => {
                tracing::warn!(
                    "company tools: cannot open vault {}: {e}",
                    cfg.vault.raw_db.display()
                );
                None
            }
        }
    } else {
        None
    };
    let tool_deps = Arc::new(ToolDependencies {
        workspace_root: cfg.workspace_root.clone(),
        sandbox_root,
        deny_roots: deny_roots.clone(),
        kb: kb.clone(),
        office: Arc::new(SovereignOfficeWriter::new(&cfg.templates_dir)),
        sandbox: Arc::new(SovereignSandbox::new()),
        artifacts: Arc::clone(&artifacts),
        company_vault: Some(
            Arc::new(
                DaemonCompanyVault::new(kb.clone(), company_vault_db)
                    .with_notes_dir(cfg.vault.notes_dir.clone()),
            ) as Arc<dyn CompanyVaultBackend>,
        ),
    });
    let approvals = Arc::new(ApprovalHub::new());
    let ring = if cfg.ring.enabled {
        let roots = Arc::new(
            RingRoots::from_config(&cfg.ring.roots, &cfg.workspace_root, &deny_roots)
                .map_err(|e| e.to_sovereign_error())?,
        );
        let store = Arc::new(
            RingStore::open(cfg.data_dir.join("ring").join("ring.sqlite"))
                .map_err(|e| e.to_sovereign_error())?,
        );
        let quarantine_dir = cfg.data_dir.join("ring").join("quarantine");
        let host = Arc::new(LocalFileHost::new((*roots).clone(), quarantine_dir.clone()));
        let recipes = if cfg.ring.recipes_dir.exists() {
            load_recipes_dir(&cfg.ring.recipes_dir).map_err(|e| e.to_sovereign_error())?
        } else {
            tracing::warn!(
                path = %cfg.ring.recipes_dir.display(),
                "ring.recipes_dir missing; Ring loaded 0 recipes"
            );
            Vec::new()
        };
        let ring_llm = agent_llm
            .clone()
            .unwrap_or_else(|| Arc::new(UnavailableAgentLlm));
        let mail_policy_cfg = MailPolicyConfig {
            enabled: cfg.ring.mail.enabled,
            smtp_host: cfg.ring.mail.smtp_host.clone(),
            smtp_username: cfg.ring.mail.smtp_username.clone(),
            from_address: cfg.ring.mail.from_address.clone(),
            allowed_recipient_domains: cfg.ring.mail.allowed_recipient_domains.clone(),
            max_recipients: cfg.ring.mail.max_recipients,
            max_attachments: cfg.ring.mail.max_attachments,
            max_attachment_mb: cfg.ring.mail.max_attachment_mb,
            send_delay_secs: cfg.ring.mail.send_delay_secs,
        };
        let (mail_transport, mail_reader) = if cfg.ring.mail.enabled {
            // The demo Mailpit supervisor only starts for the explicit
            // mailpit reader; local/hybrid mode never dials or spawns it.
            let supervisor = if cfg.ring.mail.reader == "mailpit"
                && cfg.ring.mail.demo_server.is_some()
            {
                match MailpitSupervisor::start(&cfg.ring.mail, &cfg.data_dir) {
                    Ok(sup) => Some(Arc::new(sup)),
                    Err(err) => {
                        tracing::error!(error = %err, "demo mail server failed to start; mail_unavailable");
                        None
                    }
                }
            } else {
                None
            };
            if cfg.ring.mail.reader == "mailpit"
                && cfg.ring.mail.demo_server.is_some()
                && supervisor.is_none()
            {
                (None, None)
            } else if cfg.ring.mail.reader == "local" {
                let hybrid = Arc::new(HybridMailBackend::new(
                    Arc::clone(&store),
                    cfg.ring.mail.clone(),
                    cfg.data_dir.clone(),
                ));
                if cfg.ring.mail.relay_enabled {
                    spawn_relay_retry_loop(Arc::clone(&hybrid));
                }
                (
                    Some(Arc::clone(&hybrid) as Arc<dyn MailTransport>),
                    Some(hybrid as Arc<dyn MailReader>),
                )
            } else {
                let secret_path = default_mail_secret_path(&cfg.data_dir);
                let transport = Arc::new(
                    LettreTransport::new(cfg.ring.mail.clone(), secret_path)
                        .with_supervisor(supervisor.clone())
                        .with_store_and_data_dir(
                            Some(Arc::clone(&store)),
                            cfg.data_dir.clone(),
                        ),
                ) as Arc<dyn MailTransport>;
                let reader = if cfg.ring.mail.reader == "mailpit" {
                    match MailpitReader::new(cfg.ring.mail.clone()) {
                        Ok(r) => Some(
                            Arc::new(
                                r.with_supervisor(supervisor)
                                    .with_store(Some(Arc::clone(&store))),
                            ) as Arc<dyn MailReader>,
                        ),
                        Err(err) => {
                            tracing::warn!(error = %err, "MailpitReader unavailable");
                            None
                        }
                    }
                } else {
                    None
                };
                (Some(transport), reader)
            }
        } else {
            (None, None)
        };
        let extractor = ring_extractor.unwrap_or_else(|| {
            let no_vision_pipeline =
                Arc::new(build_ingest_pipeline(cfg).with_deny_roots(ingest_deny_roots.clone()));
            Arc::new(RingExtract::new(no_vision_pipeline, vision)) as Arc<dyn DocExtractor>
        });
        let domain_glossary = cfg
            .vault
            .enabled
            .then(|| sovereign_kb::vault::load_domain(&cfg.vault.domain_file).ok().flatten())
            .flatten()
            .map(|domain| {
                let first_entity = domain.entities.first();
                RoleTemplateGlossary {
                    org_kind: domain
                        .org_kind_guess
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| domain.glossary.get("org_kind").cloned()),
                    entity_singular: first_entity
                        .map(|e| e.name.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .or_else(|| domain.glossary.get("entity_singular").cloned()),
                    entity_plural: first_entity
                        .map(|e| e.plural.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .or_else(|| domain.glossary.get("entity_plural").cloned()),
                    location_singular: domain.glossary.get("location_singular").cloned(),
                }
            });
        let mut runtime = RingRuntime::new(
            store,
            host,
            roots,
            quarantine_dir,
            recipes,
            ring_llm,
            Arc::clone(&approvals),
            Arc::clone(&audit) as Arc<dyn AgentAuditSink>,
            RingRuntimeConfig {
                approval_timeout_secs: cfg.ring.approval_timeout_secs,
                undo_retention_days: cfg.ring.undo_retention_days,
                max_plan_steps: cfg.ring.max_plan_steps,
                max_delegation_depth: cfg.ring.max_delegation_depth,
                delegation_max_tokens: cfg.ring.delegation_max_tokens,
                executor: if cfg.ring.executor == "loop" {
                    RingExecutorMode::Loop
                } else {
                    RingExecutorMode::Planner
                },
                ..RingRuntimeConfig::default()
            },
        )
        .with_artifacts(Arc::clone(&artifacts))
        .with_tool_deps(Arc::clone(&tool_deps))
        .with_caller_resolver(Arc::new(DaemonCallerResolver::new(Arc::clone(&users))))
        .with_extractor(extractor)
        .with_personas(ring_bots)
        .with_mail(mail_policy_cfg, mail_transport, mail_reader);
        if let Some(glossary) = domain_glossary {
            runtime = runtime.with_domain_glossary(glossary);
        }
        Some(Arc::new(runtime))
    } else {
        None
    };

    Ok(AppServices {
        kb,
        users,
        pipeline,
        audit,
        bots,
        personas,
        gpu,
        agent_llm,
        approvals,
        artifacts,
        tool_deps,
        approval_timeout: DEFAULT_APPROVAL_TIMEOUT,
        ring,
    })
}

/// New-user request for `sovereign user add` (CW-04 identity).
pub struct UserAddSpec {
    pub user_id: Option<String>,
    pub display_name: Option<String>,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
}

/// Created user plus its one-time bearer token (printed once, never logged).
pub struct CreatedUser {
    pub user_id: String,
    pub display_name: String,
    pub groups: Vec<String>,
    pub clearances: Vec<String>,
    pub token: String,
}

/// Create a user in `ring_users` and audit the creation (without the token).
pub fn run_user_add(cfg: &SovereignConfig, spec: UserAddSpec) -> Result<CreatedUser> {
    let token = generate_session_token();
    let user_id = spec
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("usr_{}", &token[..12]));
    let display_name = spec
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| user_id.clone());
    let store = UserStore::open(UserStore::ring_db_path(&cfg.data_dir))?;
    let request = NewUser::new(
        &user_id,
        &display_name,
        spec.groups,
        spec.clearances,
        &token,
    )?;
    let record = store.add_user(&request)?;
    let audit = AuditStore::open(&cfg.data_dir)?;
    audit.append(serde_json::json!({
        "kind": "user_added",
        "user_id": record.user_id,
        "display_name": record.display_name,
        "groups": record.groups,
        "clearances": record.clearances,
        "by": workstation_user_id(),
    }))?;
    Ok(CreatedUser {
        user_id: record.user_id,
        display_name: record.display_name,
        groups: record.groups,
        clearances: record.clearances,
        token,
    })
}

pub fn workstation_user_id() -> String {
    let var = if cfg!(windows) { "USERNAME" } else { "USER" };
    let name = std::env::var(var)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    format!("local:{name}")
}

struct UnavailableAgentLlm;

impl AgentLlm for UnavailableAgentLlm {
    fn stream_completion<'life0, 'async_trait>(
        &'life0 self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        _delta_tx: mpsc::UnboundedSender<String>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionResponse>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async {
            Err(SovereignError::Unavailable(
                "Local LLM runtime is not configured in sovereign.toml".to_owned(),
            ))
        })
    }
}

#[cfg(debug_assertions)]
struct ScriptedFileEntry {
    content: String,
    delay_ms: u64,
}

#[cfg(debug_assertions)]
struct ScriptedFileAgentLlm {
    outputs: std::sync::Mutex<std::collections::VecDeque<ScriptedFileEntry>>,
}

#[cfg(debug_assertions)]
impl AgentLlm for ScriptedFileAgentLlm {
    fn stream_completion<'life0, 'async_trait>(
        &'life0 self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionResponse>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let next = self.outputs.lock().ok().and_then(|mut q| q.pop_front());
        Box::pin(async move {
            let entry = next.ok_or_else(|| {
                SovereignError::Internal("SOVEREIGN_TEST_SCRIPTED_LLM outputs exhausted".to_owned())
            })?;
            if entry.delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(entry.delay_ms)).await;
            }
            let _ = delta_tx.send(entry.content.clone());
            Ok(CompletionResponse {
                content: entry.content,
                tool_calls: Vec::new(),
                model: "scripted-7b".to_owned(),
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        })
    }
}

/// Test-only debug hook reading scripted Ring model outputs from `SOVEREIGN_TEST_SCRIPTED_LLM`.
#[cfg(debug_assertions)]
fn debug_scripted_ring_llm() -> Option<Arc<dyn AgentLlm>> {
    let raw_path = std::env::var("SOVEREIGN_TEST_SCRIPTED_LLM").ok()?;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(trimmed).ok()?;
    let items: Vec<serde_json::Value> = serde_json::from_str(&text).ok()?;
    let mut entries = std::collections::VecDeque::with_capacity(items.len());
    for item in items {
        match item {
            serde_json::Value::String(content) => entries.push_back(ScriptedFileEntry {
                content,
                delay_ms: 0,
            }),
            serde_json::Value::Object(map) => {
                let content = map
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                let delay_ms = map.get("delay_ms").and_then(|v| v.as_u64()).unwrap_or(0);
                entries.push_back(ScriptedFileEntry { content, delay_ms });
            }
            _ => {}
        }
    }
    Some(Arc::new(ScriptedFileAgentLlm {
        outputs: std::sync::Mutex::new(entries),
    }))
}

#[cfg(not(debug_assertions))]
fn debug_scripted_ring_llm() -> Option<Arc<dyn AgentLlm>> {
    None
}

fn build_optional_pdf(cfg: &SovereignConfig) -> Option<Arc<dyn PdfExtractor>> {
    let dir = cfg.pdfium_lib_dir.as_ref()?;
    let extractor = PdfiumExtractor::new(dir);
    match extractor.check_available() {
        Ok(()) => Some(Arc::new(extractor)),
        Err(err) => {
            tracing::warn!(
                path = %dir.display(),
                error = %err,
                "PDFium unavailable; PDF ingestion disabled"
            );
            None
        }
    }
}

fn build_optional_ocr(cfg: &SovereignConfig) -> Option<Arc<dyn OcrEngine>> {
    ensure_shared_ort_env();
    let (Some(det), Some(rec), Some(dict)) = (
        cfg.ocr_det_model_path.as_ref(),
        cfg.ocr_rec_model_path.as_ref(),
        cfg.ocr_dict_path.as_ref(),
    ) else {
        tracing::warn!("OCR paths not fully configured; image OCR disabled");
        return None;
    };

    let ocr_cfg = OarOcrConfig::new(det, rec, dict)
        .with_det_limit_side_len(cfg.ocr_det_limit_side_len)
        .with_det_unclip_ratio(cfg.ocr_det_unclip_ratio);

    match OarOcrEngine::new(ocr_cfg) {
        Ok(engine) => Some(Arc::new(engine)),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "PP-OCRv5 ONNX unavailable; image OCR disabled"
            );
            None
        }
    }
}

#[cfg(test)]
mod cw04_user_tests {
    use super::*;

    #[test]
    fn user_add_creates_audited_user_with_lookup_token() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cw04_user_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("workspace")).unwrap();
        let config_path = root.join("sovereign.toml");
        std::fs::write(
            &config_path,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&config_path), None).unwrap();
        let created = run_user_add(
            &cfg,
            UserAddSpec {
                user_id: Some("usr_ops".to_owned()),
                display_name: Some("Ops User".to_owned()),
                groups: vec!["ops".to_owned()],
                clearances: vec!["confidential".to_owned(), "pii".to_owned()],
            },
        )
        .unwrap();
        assert_eq!(created.user_id, "usr_ops");
        assert_eq!(created.token.len(), 64);
        let store = UserStore::open(UserStore::ring_db_path(&cfg.data_dir)).unwrap();
        let found = store
            .find_by_token(&created.token)
            .unwrap()
            .expect("token lookup");
        assert_eq!(found.user_id, "usr_ops");
        let audit = AuditStore::open(&cfg.data_dir).unwrap();
        let blob = serde_json::to_string(&audit.events_since(0).unwrap()).unwrap();
        assert!(blob.contains("user_added") && blob.contains("usr_ops"));
        assert!(!blob.contains(&created.token));
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod deny_root_tests {
    use super::*;

    #[test]
    fn agent_file_deny_roots_cover_assets_but_ingest_keeps_existing_scope() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_deny_roots_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        for dir in [
            "workspace",
            "data",
            "gui",
            "bots",
            "recipes",
            "templates",
            ".git",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let config_path = root.join("sovereign.toml");
        std::fs::write(
            &config_path,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nweb_gui_dist = \"./gui\"\nbots_dir = \"./bots\"\ntemplates_dir = \"./templates\"\n[ring]\nrecipes_dir = \"./recipes\"\n",
        )
        .unwrap();
        let cfg = SovereignConfig::load(Some(&config_path), None).unwrap();
        let key_path = root.join("key").join("audit.key");
        let ingest = ingest_deny_roots(&cfg.data_dir, &key_path);
        let agent = agent_deny_roots(&cfg, &ingest);

        for path in [
            &cfg.web_gui_dist,
            &cfg.bots_dir,
            &cfg.ring.recipes_dir,
            &cfg.templates_dir,
        ] {
            assert!(agent.contains(path));
            assert!(!ingest.contains(path));
        }
        assert!(agent.contains(&config_path));
        assert!(agent.contains(&root.join(".git")));
        let _ = std::fs::remove_dir_all(root);
    }
}

// ---- Vault maintenance scheduler (CW-07 F9) ----

/// One maintenance-cycle outcome.
#[derive(Debug, Clone, Default)]
pub struct VaultMaintenanceReport {
    pub drop_dirs_polled: usize,
    pub digest_scopes: usize,
    pub drop_ingested: usize,
    pub drop_moved: usize,
    pub watched_ingested: usize,
    pub rollup_buckets: u64,
    pub retention: Option<RetentionReport>,
}

/// Daemon audit adapter: vault audit events flow into the daemon's single
/// HMAC ledger (no second ledger handle on the same files).
#[derive(Clone)]
pub struct DaemonAuditSink(pub Arc<AuditStore>);

impl sovereign_kb::vault::AuditSink for DaemonAuditSink {
    fn append_event(&self, event: serde_json::Value) -> Result<()> {
        self.0.append(event).map(|_| ())
    }
}

/// Run one maintenance cycle: ensure watched entries, poll drop dirs, scan
/// watched dirs, rebuild hourly buckets for sources with fresh data, and
/// optionally enforce retention. Drop polling is fail-closed: without a
/// registered drop source there is no access label, so nothing polls.
pub fn run_vault_maintenance_once<A: AuditSink>(
    db: &VaultDb,
    cfg: &VaultConfig,
    audit: Option<&A>,
    run_retention: bool,
) -> Result<VaultMaintenanceReport> {
    let caller = Caller::workstation_admin();
    let mut report = VaultMaintenanceReport::default();
    for entry in &cfg.watched_folders {
        db.insert_source(
            &caller,
            &NewSource {
                source_id: watched_source_id(&entry.path),
                kind: "watched_folder".to_owned(),
                location: entry.path.to_string_lossy().into_owned(),
                scope: entry.scope.clone(),
                labels: entry.labels.clone(),
                clearance: entry.clearance.clone(),
                retention_days: entry.retention_days.unwrap_or(cfg.retention_days),
            },
        )?;
    }
    let sources = db.list_sources(&caller)?;
    let drop_sources: Vec<_> = sources
        .iter()
        .filter(|s| s.kind == "drop_folder" && s.enabled)
        .collect();
    let mut active: BTreeSet<String> = BTreeSet::new();
    let mut polled_drop_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for src in &drop_sources {
        let dir = PathBuf::from(&src.location);
        if !dir.is_dir() {
            continue;
        }
        let dedup_key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !polled_drop_dirs.insert(dedup_key) {
            continue;
        }
        let rep = poll_drop_dir_as(db, &caller, audit, src, &dir)?;
        report.drop_dirs_polled += 1;
        report.drop_ingested += rep.ingested;
        report.drop_moved += rep.moved;
        if rep.ingested > 0 {
            active.insert(src.source_id.clone());
        }
    }
    for src in sources
        .iter()
        .filter(|s| s.kind == "watched_folder" && s.enabled)
    {
        let rep = scan_watched_dir_as(db, &caller, audit, src)?;
        report.watched_ingested += rep.ingested;
        if rep.ingested > 0 {
            active.insert(src.source_id.clone());
        }
    }
    for id in &active {
        report.rollup_buckets += rebuild_hourly(db, &caller, Some(id))?;
    }
    if run_retention {
        report.retention = Some(apply_retention_now(db, &caller, audit, None)?);
    }
    // Nightly digest: once per scope + local day, past [vault].digest_time.
    // A scope that fails warns and continues (completion is recorded only
    // after a successful run, so a missed scope retries on the next cycle).
    if past_local_hhmm(&cfg.digest_time) {
        let today = local_today_ymd();
        let scopes = db.list_source_scopes_as(&caller)?;
        let audit_ref: Option<&dyn AuditSink> = audit.map(|sink| sink as &dyn AuditSink);
        for scope in &scopes {
            if db.digest_run_exists(&caller, scope, &today)? {
                continue;
            }
            match run_digest(
                db,
                &caller,
                &cfg.notes_dir,
                audit_ref,
                Some(scope),
                &today,
                None,
            ) {
                Ok(outcome) => report.digest_scopes += outcome.digests_written,
                Err(err) => tracing::warn!("vault digest for scope '{scope}' failed: {err}"),
            }
        }
    }
    Ok(report)
}

/// Deterministic watched-source id from the configured path (FNV-1a: stable
/// across restarts without extra deps; an id hash, not security).
fn watched_source_id(path: &Path) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in path.to_string_lossy().bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("src_watch_{hash:016x}")
}

/// Background vault maintenance loop handle.
pub struct VaultScheduler {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl VaultScheduler {
    /// Stop the loop and wait for the worker to finish.
    pub async fn shutdown(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for VaultScheduler {
    fn drop(&mut self) {
        // Backstop: an in-flight cycle may cut mid-poll, but file-level
        // transactions keep the store consistent and skipped moves re-poll.
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// Start the background loop (first tick immediate, then every
/// `poll_interval_secs`; retention at most daily). The blocking SQLite work
/// runs on the blocking pool so the async runtime never stalls.
pub fn start_vault_scheduler(
    vault: Arc<VaultDb>,
    cfg: VaultConfig,
    audit: Arc<AuditStore>,
) -> Result<VaultScheduler> {
    let caller = Caller::workstation_admin();
    if cfg.drop_folder.is_some()
        && vault
            .list_sources(&caller)?
            .iter()
            .all(|s| !(s.kind == "drop_folder" && s.enabled))
    {
        tracing::warn!("vault drop polling idle: no enabled drop_folder source registered");
    }
    let sink = DaemonAuditSink(audit);
    let handle = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(
            cfg.poll_interval_secs.max(1),
        ));
        let mut last_retention: Option<std::time::Instant> = None;
        loop {
            interval.tick().await;
            let retention_due = last_retention
                .map(|t| t.elapsed() >= std::time::Duration::from_secs(24 * 3600))
                .unwrap_or(true);
            let db = Arc::clone(&vault);
            let cycle_cfg = cfg.clone();
            let cycle_sink = sink.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                run_vault_maintenance_once(&db, &cycle_cfg, Some(&cycle_sink), retention_due)
            })
            .await;
            match outcome {
                Ok(Ok(report)) => {
                    if retention_due {
                        last_retention = Some(std::time::Instant::now());
                    }
                    tracing::debug!(
                        drop_ingested = report.drop_ingested,
                        watched_ingested = report.watched_ingested,
                        rollup_buckets = report.rollup_buckets,
                        "vault maintenance cycle complete"
                    );
                }
                Ok(Err(e)) => tracing::warn!("vault maintenance cycle failed: {e}"),
                Err(e) => tracing::warn!("vault maintenance worker failed: {e}"),
            }
        }
    });
    Ok(VaultScheduler {
        handle: Some(handle),
    })
}

/// Start the scheduler when `[vault].enabled`; degrade to `None` (logged)
/// when the raw store cannot be opened.
pub fn maybe_start_vault_scheduler(
    cfg: &VaultConfig,
    audit: Arc<AuditStore>,
) -> Option<VaultScheduler> {
    if !cfg.enabled {
        return None;
    }
    let vault = match VaultDb::open(&cfg.raw_db) {
        Ok(db) => Arc::new(db),
        Err(e) => {
            tracing::warn!(
                "vault scheduler disabled: cannot open {}: {e}",
                cfg.raw_db.display()
            );
            return None;
        }
    };
    match start_vault_scheduler(vault, cfg.clone(), audit) {
        Ok(scheduler) => Some(scheduler),
        Err(e) => {
            tracing::warn!("vault scheduler disabled: {e}");
            None
        }
    }
}
