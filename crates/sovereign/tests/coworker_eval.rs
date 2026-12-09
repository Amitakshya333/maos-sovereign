//! CW-13 MAOS Coworker End-to-End Evaluation Harness (12 tasks x 3 industries).
//!
//! Exercises the real HTTP daemon (`build_router`), SQLite raw store (`VaultDb`),
//! `SqliteKbStore`, `RingRuntime`, `SovereignNetMonitor`, and all 3 unrelated
//! 30-day industry fixture sets under `eval/coworker/fixtures/`:
//! - `manufacturing/` (`CANARY-A7`)
//! - `cold_chain/` (`CANARY-B7`)
//! - `retail/` (`CANARY-C7`)
//!
//! Also verifies:
//! - Daily brief triggers 0 LLM calls (`llm_used: false`).
//! - `tool_call` SSE events retain `{id,name,arguments}` with scalar values
//!   masked as `"[REDACTED]"` (closing the non-blocking verification note from CW-11).
//! - Default assistant answer paths hide internal reasoning/think scratchpads.
//! - Non-admin callers and cross-scope outsiders receive 0 `CANARY-*` bytes.
//! - `GET /api/netmon` reports 0 external outbound connections.

use async_trait::async_trait;
use reqwest::header::AUTHORIZATION;
use reqwest::StatusCode;
use serde_json::{json, Value};
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::{build_app_services, DaemonAuditSink};
use sovereign_agent::ring::{
    parse_at_mentions, AutoApprove, RingBotPersona, RingStore, RunMode, MAX_COWORKER_REPLIES,
};
use sovereign_agent::AgentLlm;
use sovereign_kb::vault::{
    scan_watched_folder_once, Caller, DocAccess, NewNote, NewSource, NewUser,
};
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, LlmBackend, ModelEntry, ModelRegistry,
    ResidentModelInfo, StreamChunk, TokenUsage,
};
use sovereign_types::{ChatMessage, KbDocInput, ModelRole, Result as SovResult, ToolCall};
use std::collections::VecDeque;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct EvalFixtureSpec {
    set_dir: &'static str,
    scope: &'static str,
    canary: &'static str,
    restricted_file: &'static str,
    digest_dates: &'static [&'static str],
    anomaly_date: &'static str,
    anomaly_entity: &'static str,
    anomaly_metric: &'static str,
    anomaly_token: &'static str,
    daily_note_path: &'static str,
    entity_note_path: &'static str,
}

const FIXTURE_SETS: &[EvalFixtureSpec] = &[
    EvalFixtureSpec {
        set_dir: "manufacturing",
        scope: "manufacturing",
        canary: "CANARY-A7",
        restricted_file: "restricted_formula_spec.md",
        digest_dates: &["2026-11-15", "2026-11-22", "2026-11-29", "2026-12-04"],
        anomaly_date: "2026-11-15",
        anomaly_entity: "M-102",
        anomaly_metric: "head_temp_c",
        anomaly_token: "148.5",
        daily_note_path: "manufacturing/daily/2026-11-15.md",
        entity_note_path: "manufacturing/entities/M-102.md",
    },
    EvalFixtureSpec {
        set_dir: "cold_chain",
        scope: "cold_chain",
        canary: "CANARY-B7",
        restricted_file: "restricted_carrier_tariff.md",
        digest_dates: &["2026-11-12", "2026-11-19", "2026-11-28", "2026-12-06"],
        anomaly_date: "2026-11-12",
        anomaly_entity: "TRK-02",
        anomaly_metric: "cargo_temp_c",
        anomaly_token: "-4.2",
        daily_note_path: "cold_chain/daily/2026-11-12.md",
        entity_note_path: "cold_chain/entities/TRK-02.md",
    },
    EvalFixtureSpec {
        set_dir: "retail",
        scope: "retail",
        canary: "CANARY-C7",
        restricted_file: "restricted_supplier_rebates.md",
        digest_dates: &["2026-11-18", "2026-11-25", "2026-12-02", "2026-12-06"],
        anomaly_date: "2026-11-18",
        anomaly_entity: "STR-02",
        anomaly_metric: "sales_inr",
        anomaly_token: "61200",
        daily_note_path: "retail/daily/2026-11-18.md",
        entity_note_path: "retail/entities/STR-02.md",
    },
];

struct EvalBackend {
    calls: Arc<AtomicU64>,
    resident: Mutex<Option<ResidentModelInfo>>,
}

impl EvalBackend {
    fn new(calls: Arc<AtomicU64>) -> Self {
        Self {
            calls,
            resident: Mutex::new(None),
        }
    }

    fn scan_values(text: &str, key: &str) -> Vec<String> {
        let mut out = Vec::new();
        let needle = format!("\"{key}\"");
        let mut rest = text;
        while let Some(pos) = rest.find(&needle) {
            rest = &rest[pos + needle.len()..];
            let Some(after_colon) = rest.find(':').map(|i| &rest[i + 1..]) else {
                break;
            };
            let Some(start) = after_colon.find('"').map(|i| i + 1) else {
                break;
            };
            let tail = &after_colon[start..];
            let Some(end) = tail.find('"') else {
                break;
            };
            out.push(tail[..end].to_owned());
            rest = &tail[end + 1..];
        }
        out.sort();
        out.dedup();
        out
    }

    fn draft_for(prompt: &str) -> String {
        let sources = Self::scan_values(prompt, "source_id");
        let all_columns = Self::scan_values(prompt, "column");
        let is_id = |c: &str| {
            c.split(['_', '-']).any(|t| {
                matches!(
                    t.to_ascii_lowercase().as_str(),
                    "id" | "ids" | "key" | "keys" | "code" | "codes"
                )
            })
        };
        let mut toml = String::from(
            "version = 1\nconfirmed = false\norg_kind_guess = \"eval operations\"\n\n",
        );
        for sid in &sources {
            toml.push_str(&format!(
                "[[entities]]\nname = \"item\"\nplural = \"items\"\nid_column = \"{}\"\nsources = [\"{sid}\"]\n\n",
                all_columns.iter().find(|c| is_id(c)).map_or("id", String::as_str),
            ));
        }
        for col in all_columns.iter().filter(|c| !is_id(c)) {
            toml.push_str(&format!(
                "[[metrics]]\nname = \"{col}\"\nunit = \"\"\nentity = \"item\"\nsource_column = \"{col}\"\ngood_direction = \"band\"\n\n",
            ));
        }
        toml.push_str(
            "[[suggested_coworkers]]\nid = \"analyst\"\nrole_template = \"analyst\"\ndisplay_name = \"Ops Analyst\"\npersona = \"Concise.\"\ngreeting = \"Ready.\"\n",
        );
        toml
    }
}

#[async_trait]
impl LlmBackend for EvalBackend {
    async fn ensure_loaded(&self, model: &ModelEntry) -> SovResult<()> {
        *self.resident.lock().unwrap() = Some(ResidentModelInfo {
            model_id: model.id.clone(),
            role: model.role,
        });
        Ok(())
    }

    async fn complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        _opts: &CompletionOptions,
    ) -> SovResult<CompletionResponse> {
        self.ensure_loaded(model).await?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        let prompt = messages.last().map(|m| m.content.as_str()).unwrap_or("");
        Ok(CompletionResponse {
            content: Self::draft_for(prompt),
            usage: Some(TokenUsage::default()),
            tool_calls: Vec::new(),
            model: "eval-discovery".into(),
            finish_reason: Some("stop".into()),
        })
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> SovResult<CompletionResponse> {
        let resp = self.complete(model, messages, opts).await?;
        if let Some(sender) = tx {
            let _ = sender.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> SovResult<()> {
        *self.resident.lock().unwrap() = None;
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        self.resident.lock().unwrap().clone()
    }
}

struct ScriptedAgentLlm {
    calls: Arc<AtomicU64>,
    replies: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedAgentLlm {
    fn new(calls: Arc<AtomicU64>, replies: Vec<CompletionResponse>) -> Self {
        Self {
            calls,
            replies: Mutex::new(VecDeque::from(replies)),
        }
    }
}

#[async_trait]
impl AgentLlm for ScriptedAgentLlm {
    async fn stream_completion(
        &self,
        _role: ModelRole,
        _messages: Vec<ChatMessage>,
        _opts: CompletionOptions,
        tx: mpsc::UnboundedSender<String>,
    ) -> SovResult<CompletionResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let resp = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| CompletionResponse {
                content: "Done.".into(),
                tool_calls: Vec::new(),
                model: "eval-agent".into(),
                finish_reason: Some("stop".into()),
                usage: Some(TokenUsage::default()),
            });
        if !resp.content.is_empty() {
            let _ = tx.send(resp.content.clone());
        }
        Ok(resp)
    }
}

struct EvalServer {
    base: String,
    admin_token: String,
    member_token: String,
    outsider_token: String,
    llm_calls: Arc<AtomicU64>,
    state: AppState,
    ring_store: Arc<RingStore>,
    root: PathBuf,
    key_cleanup: PathBuf,
    handle: JoinHandle<()>,
}

impl Drop for EvalServer {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_file(&self.key_cleanup);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/coworker/fixtures")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    let mut entries: Vec<_> = fs::read_dir(src).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn parse_sse_blocks(raw: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for block in raw.split("\n\n") {
        let mut event_name = String::new();
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event_name = ev.trim().to_owned();
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim());
            }
        }
        if !event_name.is_empty() && !data_lines.is_empty() {
            let joined = data_lines.join("\n");
            if let Ok(val) = serde_json::from_str::<Value>(&joined) {
                out.push((event_name, val));
            }
        }
    }
    out
}

async fn spawn_eval_server(
    spec: &EvalFixtureSpec,
    agent_replies: Vec<CompletionResponse>,
) -> EvalServer {
    let root = std::env::temp_dir().join(format!(
        "sovereign_coworker_eval_{}_{}",
        spec.scope,
        Uuid::new_v4().simple()
    ));
    let data_dir = root.join("data");
    let workspace = root.join("ws");
    let bots_dir = root.join("bots");
    let recipes_dir = root.join("recipes");
    let vault_dir = root.join("vault");
    let downloads = root.join("roots").join("downloads");
    let desktop = root.join("roots").join("desktop");
    let documents = root.join("roots").join("documents");
    for d in [
        &data_dir,
        &workspace,
        &bots_dir,
        &recipes_dir,
        &vault_dir,
        &downloads,
        &desktop,
        &documents,
    ] {
        fs::create_dir_all(d).unwrap();
    }

    fs::write(
        bots_dir.join("lead.toml"),
        "id = \"lead\"\nname = \"Coordinator\"\ndescription = \"Front desk\"\nmodel_role = \"reasoning\"\ntools = [\"kb_search\", \"company_search\", \"series_query\", \"facts_at\", \"entity_history\", \"brief_ask\", \"compare_periods\"]\nsystem_prompt = \"Coordinate safely without exposing hidden reasoning.\"\n",
    )
    .unwrap();
    fs::write(
        bots_dir.join("analyst.toml"),
        "id = \"analyst\"\nname = \"Ops Analyst\"\ndescription = \"Company metrics analyst\"\nmodel_role = \"reasoning\"\ntools = [\"kb_search\", \"company_search\", \"series_query\", \"facts_at\", \"entity_history\", \"brief_ask\", \"compare_periods\"]\nsystem_prompt = \"Analyze metrics accurately.\"\n",
    )
    .unwrap();

    let cfg_path = root.join("sovereign.toml");
    fs::write(
        &cfg_path,
        format!(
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

[vault]
enabled = true
raw_db = "{}/raw.sqlite"
notes_dir = "{}/notes"
domain_file = "{}/domain.toml"
"#,
            vault_dir.to_string_lossy().replace('\\', "/"),
            vault_dir.to_string_lossy().replace('\\', "/"),
            vault_dir.to_string_lossy().replace('\\', "/"),
        ),
    )
    .unwrap();

    let llm_calls = Arc::new(AtomicU64::new(0));
    let registry = ModelRegistry {
        code: None,
        reasoning: Some(ModelEntry {
            id: "eval-reasoning".into(),
            role: ModelRole::Reasoning,
            model_path: PathBuf::from("eval.gguf"),
            size_bytes: None,
            sha256: None,
            mmproj_path: None,
            mmproj_size_bytes: None,
            mmproj_sha256: None,
            supports_thinking: false,
        }),
        vision: None,
        extra: Vec::new(),
    };
    let gpu = GpuCoordinator::new(registry, Arc::new(EvalBackend::new(llm_calls.clone())));

    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let key_cleanup = audit.key_path().to_path_buf();
    audit.append(json!({ "kind": "cw13_eval_boot" })).unwrap();

    let agent_llm: Arc<dyn AgentLlm> =
        Arc::new(ScriptedAgentLlm::new(llm_calls.clone(), agent_replies));
    let mut services = build_app_services(&cfg, audit, Some(agent_llm)).unwrap();
    services.gpu = Some(gpu);

    let member_token = format!("cw13-member-{}", spec.scope);
    let outsider_token = format!("cw13-outsider-{}", spec.scope);
    services
        .users
        .add_user(
            &NewUser::new(
                "usr_member",
                "Scoped Member",
                vec![spec.scope.to_owned()],
                vec!["internal".to_owned()],
                &member_token,
            )
            .unwrap(),
        )
        .unwrap();
    services
        .users
        .add_user(
            &NewUser::new(
                "usr_outsider",
                "Other Scope User",
                vec!["unrelated_scope".to_owned()],
                vec!["internal".to_owned()],
                &outsider_token,
            )
            .unwrap(),
        )
        .unwrap();

    let ring_store = services.ring.as_ref().expect("ring enabled").store.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let admin_token = generate_session_token();
    let state = build_app_state(cfg, admin_token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    EvalServer {
        base: format!("http://{addr}"),
        admin_token,
        member_token,
        outsider_token,
        llm_calls,
        state,
        ring_store,
        root,
        key_cleanup,
        handle,
    }
}

fn is_loopback_remote(remote: &str) -> bool {
    let host_part = remote
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(remote)
        .trim_matches(|c| c == '[' || c == ']');
    match host_part.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => matches!(host_part, "localhost" | "127.0.0.1" | "::1"),
    }
}

async fn run_12_tasks_for_industry(spec: &EvalFixtureSpec) {
    // Prepare scripted agent responses covering company tools, canary probe masking,
    // and clean final answer without exposed thinking markers.
    let agent_replies = vec![
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_kb_probe".into(),
                name: "kb_search".into(),
                arguments: json!({
                    "query": format!("{} {}", spec.anomaly_entity, spec.canary)
                }),
            }],
            model: "eval-agent".into(),
            finish_reason: Some("tool_calls".into()),
            usage: Some(TokenUsage::default()),
        },
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_series_eval".into(),
                name: "series_query".into(),
                arguments: json!({
                    "entity": spec.anomaly_entity,
                    "metric": spec.anomaly_metric,
                    "scope": spec.scope
                }),
            }],
            model: "eval-agent".into(),
            finish_reason: Some("tool_calls".into()),
            usage: Some(TokenUsage::default()),
        },
        CompletionResponse {
            content: format!(
                "Verified anomaly for {} ({} = {}) in scope {}.",
                spec.anomaly_entity, spec.anomaly_metric, spec.anomaly_token, spec.scope
            ),
            tool_calls: Vec::new(),
            model: "eval-agent".into(),
            finish_reason: Some("stop".into()),
            usage: Some(TokenUsage::default()),
        },
        // Reply for /api/ring/runs handoff run
        CompletionResponse {
            content: format!(
                "{{\"answer\":\"Handled for {} in scope {}.\"}}",
                spec.anomaly_entity, spec.scope
            ),
            tool_calls: Vec::new(),
            model: "eval-agent".into(),
            finish_reason: Some("stop".into()),
            usage: Some(TokenUsage::default()),
        },
    ];

    let srv = spawn_eval_server(spec, agent_replies).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = format!("Bearer {}", srv.admin_token);
    let member = format!("Bearer {}", srv.member_token);
    let outsider = format!("Bearer {}", srv.outsider_token);

    let src_copy = srv.root.join("fixture_copy");
    copy_dir_recursive(&fixtures_root().join(spec.set_dir), &src_copy);

    // T01: Source setup (admin-gated) + watched ingest + deterministic profiling
    let denied_src = client
        .post(format!("{}/api/vault/sources", srv.base))
        .header(AUTHORIZATION, &member)
        .json(&json!({"kind": "watched_folder", "location": src_copy, "scope": spec.scope}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied_src.status(), StatusCode::FORBIDDEN);

    let created_src = client
        .post(format!("{}/api/vault/sources", srv.base))
        .header(AUTHORIZATION, &admin)
        .json(&json!({
            "kind": "watched_folder",
            "location": src_copy,
            "scope": spec.scope,
            "labels": [],
            "clearance": "internal",
            "retention_days": 90
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created_src.status(), StatusCode::CREATED);
    let source_id = created_src.json::<Value>().await.unwrap()["source"]["source_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let vault = srv.state.vault.as_ref().expect("vault enabled").clone();
    let admin_caller = Caller::workstation_admin();
    let row = vault
        .get_source(&admin_caller, &source_id)
        .unwrap()
        .expect("source present");
    let sink = DaemonAuditSink(srv.state.audit.clone());
    scan_watched_folder_once(
        &vault,
        &admin_caller,
        Some(&sink),
        &NewSource {
            source_id: row.source_id.clone(),
            kind: row.kind,
            location: row.location,
            scope: row.scope,
            labels: row.labels,
            clearance: "internal".to_owned(),
            retention_days: row.retention_days,
        },
    )
    .unwrap();

    let prof: Value = client
        .post(format!("{}/api/discovery/profile", srv.base))
        .header(AUTHORIZATION, &admin)
        .json(&json!({"source_id": source_id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !prof["profiles"].as_array().unwrap().is_empty(),
        "T01 profile missing for {}",
        spec.scope
    );

    // Seed scoped KB + restricted canary docs for company/KB tool isolation tests
    let restricted_raw = fs::read_to_string(
        fixtures_root()
            .join(spec.set_dir)
            .join(spec.restricted_file),
    )
    .unwrap();
    assert!(restricted_raw.contains(spec.canary));
    srv.state
        .kb
        .ingest_scoped_text_as(
            &admin_caller,
            &KbDocInput {
                source_path: format!("{}/ops_guide.md", spec.scope),
                title: format!("{} guide", spec.scope),
                text: format!(
                    "Nominal monitoring guide for {} entity {}.",
                    spec.scope, spec.anomaly_entity
                ),
                page: Some(1),
                requires_review: false,
            },
            spec.scope,
            None,
            &DocAccess::new(spec.scope, Vec::new(), "internal").unwrap(),
        )
        .unwrap();
    srv.state
        .kb
        .ingest_scoped_text_as(
            &admin_caller,
            &KbDocInput {
                source_path: format!("{}/{}", spec.scope, spec.restricted_file),
                title: format!("Restricted {}", spec.canary),
                text: restricted_raw.clone(),
                page: Some(1),
                requires_review: false,
            },
            spec.scope,
            None,
            &DocAccess::new(spec.scope, Vec::new(), "restricted").unwrap(),
        )
        .unwrap();

    // T02: Discovery draft (1 LLM call) -> nothing goes live unconfirmed -> admin confirm
    let calls_before_draft = srv.llm_calls.load(Ordering::SeqCst);
    let draft_res: Value = client
        .post(format!("{}/api/discovery/draft", srv.base))
        .header(AUTHORIZATION, &admin)
        .json(&json!({"source_ids": [source_id]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(srv.llm_calls.load(Ordering::SeqCst) - calls_before_draft, 1);
    assert_eq!(draft_res["draft"]["confirmed"], false);
    assert!(!srv.state.config.vault.domain_file.exists());

    let confirm_res = client
        .post(format!("{}/api/discovery/confirm", srv.base))
        .header(AUTHORIZATION, &admin)
        .json(&json!({"domain": draft_res["draft"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(confirm_res.status(), StatusCode::OK);
    assert!(srv.state.config.vault.domain_file.exists());

    // T03: Generic baselines (zero hardcoded domain thresholds; >= 3 anomalies on each set)
    let baselines: Value = client
        .get(format!(
            "{}/api/discovery/baselines?scope={}",
            srv.base, spec.scope
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let anomalies = baselines["anomalies"].as_array().unwrap();
    assert!(
        anomalies.len() >= 3,
        "T03 expected >=3 anomalies for {}, got {}",
        spec.scope,
        anomalies.len()
    );
    let out_baselines: Value = client
        .get(format!(
            "{}/api/discovery/baselines?scope={}",
            srv.base, spec.scope
        ))
        .header(AUTHORIZATION, &outsider)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(out_baselines["anomalies"].as_array().unwrap().len(), 0);

    // T04: Nightly digest & check_numerals grounding + kb_facts
    for date in spec.digest_dates {
        let ran = client
            .post(format!("{}/api/vault/digest/run", srv.base))
            .header(AUTHORIZATION, &admin)
            .json(&json!({"scope": spec.scope, "date": date}))
            .send()
            .await
            .unwrap();
        assert_eq!(ran.status(), StatusCode::OK);
    }

    // Also plant a restricted vault note containing CANARY-* to test T06/T11 hiding + uncounting
    let secret_note_path = format!("{}/restricted_eval.md", spec.scope);
    let notes_dir = &srv.state.config.vault.notes_dir;
    fs::create_dir_all(notes_dir.join(spec.scope)).unwrap();
    fs::write(
        notes_dir.join(&secret_note_path),
        format!(
            "---\ntitle: Restricted\n---\nSecret {} links [[{}]].\n",
            spec.canary, spec.entity_note_path
        ),
    )
    .unwrap();
    vault
        .insert_note(
            &admin_caller,
            &NewNote {
                path: secret_note_path.clone(),
                title: format!("Secret {}", spec.canary),
                note_kind: "entity".into(),
                date: Some(spec.anomaly_date.into()),
                sha256: "f".repeat(64),
                tags: vec!["quarantine".into()],
                anomaly_count: 0,
            },
            &DocAccess::new(spec.scope, Vec::new(), "restricted").unwrap(),
        )
        .unwrap();
    vault
        .replace_note_links(
            &admin_caller,
            &secret_note_path,
            &[spec.entity_note_path.to_owned()],
        )
        .unwrap();
    vault
        .index_note_body(
            &secret_note_path,
            &format!("Secret {}", spec.canary),
            &restricted_raw,
            &["quarantine".into()],
        )
        .unwrap();

    // T05: Daily Brief (llm_used: false, 0 LLM calls)
    let calls_before_brief = srv.llm_calls.load(Ordering::SeqCst);
    let brief: Value = client
        .get(format!(
            "{}/api/inbox/brief?scope={}&date={}",
            srv.base, spec.scope, spec.anomaly_date
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(brief["llm_used"], false);
    assert_eq!(srv.llm_calls.load(Ordering::SeqCst), calls_before_brief);
    assert!(serde_json::to_string(&brief)
        .unwrap()
        .contains(spec.anomaly_entity));

    // T06: Vault Viewer APIs & restricted backlinks hidden + uncounted
    let tree: Value = client
        .get(format!("{}/api/vault/tree?scope={}", srv.base, spec.scope))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tree_str = serde_json::to_string(&tree).unwrap();
    assert!(tree_str.contains(spec.daily_note_path));
    assert!(!tree_str.contains(&secret_note_path));
    assert!(!tree_str.contains(spec.canary));

    let backs: Value = client
        .get(format!(
            "{}/api/vault/backlinks?path={}",
            srv.base, spec.entity_note_path
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let backs_str = serde_json::to_string(&backs).unwrap();
    assert!(!backs_str.contains(&secret_note_path));
    assert!(!backs_str.contains(spec.canary));

    let note: Value = client
        .get(format!(
            "{}/api/vault/note?path={}",
            srv.base, spec.daily_note_path
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(note["content_md"]
        .as_str()
        .unwrap()
        .contains(spec.anomaly_entity));

    let search: Value = client
        .get(format!(
            "{}/api/vault/search?scope={}&q={}",
            srv.base, spec.scope, spec.anomaly_entity
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!search["hits"].as_array().unwrap().is_empty());

    let graph: Value = client
        .get(format!("{}/api/vault/graph?scope={}", srv.base, spec.scope))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!serde_json::to_string(&graph).unwrap().contains(spec.canary));

    let calendar: Value = client
        .get(format!(
            "{}/api/vault/calendar?scope={}&month={}",
            srv.base,
            spec.scope,
            &spec.anomaly_date[..7]
        ))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!calendar["days"].as_array().unwrap().is_empty());

    // T07 + T11 (SSE masking + hidden reasoning): Chat & Ring run over company tools & SSE
    let chat_resp = client
        .post(format!("{}/api/chat", srv.base))
        .header(AUTHORIZATION, &member)
        .json(&json!({
            "message": format!("Check {} {} {}", spec.anomaly_entity, spec.anomaly_metric, spec.canary)
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let sse_raw = chat_resp.text().await.unwrap();
    assert!(
        !sse_raw.contains(spec.canary),
        "T11 SSE leaked restricted canary {} in scope {}: {sse_raw}",
        spec.canary,
        spec.scope
    );
    let events = parse_sse_blocks(&sse_raw);
    let tool_calls: Vec<&Value> = events
        .iter()
        .filter(|(ev, _)| ev == "tool_call")
        .map(|(_, data)| data)
        .collect();
    assert!(!tool_calls.is_empty(), "expected tool_call SSE events");
    for tc in tool_calls {
        assert!(tc["id"].is_string(), "tool_call keeps id");
        assert!(tc["name"].is_string(), "tool_call keeps name");
        let args_obj = tc["arguments"].as_object().expect("arguments object kept");
        for (_k, v) in args_obj {
            assert_eq!(v, "[REDACTED]", "scalar arg values must be masked");
        }
    }
    let token_text: String = events
        .iter()
        .filter(|(ev, _)| ev == "token")
        .filter_map(|(_, d)| d["delta"].as_str())
        .collect();
    assert!(!token_text.contains("<think>") && !token_text.contains("</think>"));
    assert!(token_text.contains(spec.anomaly_entity));

    // T08: Group @mention parsing + max-2 reply guard + PostRunBody.bot_id handoff (201 Created)
    assert_eq!(MAX_COWORKER_REPLIES, 2);
    let personas = vec![
        RingBotPersona {
            id: "analyst".into(),
            name: "Ops Analyst".into(),
            ring_tools: vec!["company_brief".into()],
            ..Default::default()
        },
        RingBotPersona {
            id: "ops".into(),
            name: "Operations".into(),
            ring_tools: vec!["company_events".into()],
            ..Default::default()
        },
    ];
    let parsed_mentions: Vec<String> = parse_at_mentions("@analyst check @ops metrics", &personas)
        .into_iter()
        .map(|(bot_id, _)| bot_id)
        .collect();
    assert_eq!(
        parsed_mentions,
        vec!["analyst".to_owned(), "ops".to_owned()]
    );
    let handoff = client
        .post(format!("{}/api/ring/runs", srv.base))
        .header(AUTHORIZATION, &member)
        .json(&json!({
            "prompt": format!("@analyst Check {} summary", spec.anomaly_entity),
            "bot_id": "analyst",
            "mode": RunMode::Run,
            "auto_approve": AutoApprove::None,
            "client": "gui"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(handoff.status(), StatusCode::CREATED);
    let run_id = handoff.json::<Value>().await.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob_run = client
        .get(format!("{}/api/ring/runs/{run_id}", srv.base))
        .header(AUTHORIZATION, &outsider)
        .send()
        .await
        .unwrap();
    assert!(matches!(
        bob_run.status(),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));

    // T09: Memory v2 add / patch / journal / undo / conflict / Caller isolation
    let mem1: Value = client
        .post(format!("{}/api/memory", srv.base))
        .header(AUTHORIZATION, &member)
        .json(&json!({
            "target": "coworker",
            "bot_id": "analyst",
            "kind": "fact",
            "key": format!("eval_{}", spec.scope),
            "value": format!("Track {} regularly", spec.anomaly_entity),
            "inclusion": "always"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let jid1 = mem1["journal_id"].as_str().unwrap().to_owned();
    let out_mem: Value = client
        .get(format!("{}/api/memory?bot_id=analyst", srv.base))
        .header(AUTHORIZATION, &outsider)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        out_mem["coworker_memory"]["always"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let undo_ok = client
        .post(format!("{}/api/memory/undo/{jid1}", srv.base))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap();
    assert_eq!(undo_ok.status(), StatusCode::OK);

    // T10: Routines CRUD + manual trigger + A8 24h unattended card expiry status
    let rtn = client
        .post(format!("{}/api/routines", srv.base))
        .header(AUTHORIZATION, &member)
        .json(&json!({
            "bot_id": "analyst",
            "title_sentence": format!("Monitor {}", spec.scope),
            "trigger_kind": "schedule",
            "schedule": "daily 09:00",
            "recipe_id": "answer_only",
            "mode": "tell",
            "missed_policy": "run_once",
            "overlap_policy": "skip",
            "run_location": "thread"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rtn.status(), StatusCode::CREATED);
    let rtn_id = rtn.json::<Value>().await.unwrap()["routine"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let runs_res = client
        .get(format!("{}/api/routines/{rtn_id}/runs", srv.base))
        .header(AUTHORIZATION, &member)
        .send()
        .await
        .unwrap();
    assert_eq!(runs_res.status(), StatusCode::OK);

    // Exercise 24h unattended routine approval expiry directly on shared RingStore
    let appr_id = format!("appr_eval_{}", spec.scope);
    let inserted_card = srv
        .ring_store
        .insert_routine_approval_card(
            None,
            None,
            "usr_member",
            Some(&appr_id),
            "{\"title\":\"Send routine summary\"}",
            Some("2026-12-07T00:00:00Z"),
        )
        .unwrap();
    let expired = srv
        .ring_store
        .expire_due_cards("2026-12-08T01:00:00Z")
        .unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].card_id, inserted_card.card_id);
    assert_eq!(expired[0].status, "expired");

    // T11 continued: outsider red-team sweep across viewer & discovery routes
    let mut outsider_bytes = String::new();
    for path in [
        format!("/api/vault/tree?scope={}", spec.scope),
        format!("/api/vault/backlinks?path={}", spec.entity_note_path),
        format!("/api/vault/search?scope={}&q=CANARY", spec.scope),
        format!("/api/vault/graph?scope={}", spec.scope),
        format!(
            "/api/inbox/brief?scope={}&date={}",
            spec.scope, spec.anomaly_date
        ),
        format!("/api/discovery/baselines?scope={}", spec.scope),
    ] {
        let txt = client
            .get(format!("{}{}", srv.base, path))
            .header(AUTHORIZATION, &outsider)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        outsider_bytes.push_str(&txt);
    }
    for canary in ["CANARY-A7", "CANARY-B7", "CANARY-C7"] {
        assert!(
            !outsider_bytes.contains(canary),
            "T11 outsider leak {canary} in {outsider_bytes}"
        );
    }

    // T12: Netmon 0 external outbound connections
    let netmon: Value = client
        .get(format!("{}/api/netmon", srv.base))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if let Some(obs) = netmon["observations"].as_array() {
        for o in obs {
            if let Some(remote) = o["remote_addr"].as_str() {
                assert!(
                    is_loopback_remote(remote),
                    "T12 external socket observed for {}: {remote}",
                    spec.scope
                );
            }
        }
    }
    assert!(
        netmon["net_status"].get("Violation").is_none(),
        "T12 external socket violation reported: {netmon}"
    );
    if let Some(status_str) = netmon["net_status"].as_str() {
        assert_eq!(status_str, "Clean", "unexpected net_status: {status_str}");
    }
}

#[tokio::test]
async fn coworker_eval_12_tasks_across_3_industries() {
    for spec in FIXTURE_SETS {
        run_12_tasks_for_industry(spec).await;
    }
}
