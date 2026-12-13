//! CW-09 discovery + onboarding API: source setup, deterministic profile,
//! scripted draft, owner confirm, status, and baselines over HTTP. One
//! `#[ignore]`d test performs the single live LLM draft under `gpu.lock`.

use async_trait::async_trait;
use reqwest::header::AUTHORIZATION;
use sovereign::audit::AuditStore;
use sovereign::config::SovereignConfig;
use sovereign::server::{build_app_state, build_router, generate_session_token, AppState};
use sovereign::services::{build_app_services, DaemonAuditSink};
use sovereign_kb::vault::{scan_watched_folder_once, Caller, NewSource, NewUser};
use sovereign_llm::{
    CompletionOptions, CompletionResponse, GpuCoordinator, LlmBackend, ModelEntry, ModelRegistry,
    ResidentModelInfo, StreamChunk,
};
use sovereign_types::{ChatMessage, ModelRole, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const GPU_LOCK_PATH: &str = r"C:\maos-sovereign-wt\gpu.lock";

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cw09_test_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Scripted stand-in for the local model: builds a valid draft from the
/// profile facts embedded in the prompt (no industry knowledge).
struct ScriptBackend {
    calls: Arc<AtomicU64>,
    resident: Mutex<Option<ResidentModelInfo>>,
}

impl ScriptBackend {
    fn new(calls: Arc<AtomicU64>) -> Self {
        Self {
            calls,
            resident: Mutex::new(None),
        }
    }

    /// Minimal `"key": "value"` scanner over the prompt text.
    fn scan_values(text: &str, key: &str) -> Vec<String> {
        let mut out = Vec::new();
        let needle = format!("\"{key}\"");
        let mut rest = text;
        while let Some(pos) = rest.find(&needle) {
            rest = &rest[pos + needle.len()..];
            let after_colon = match rest.find(':') {
                Some(i) => &rest[i + 1..],
                None => break,
            };
            let start = match after_colon.find('"') {
                Some(i) => i + 1,
                None => break,
            };
            let tail = &after_colon[start..];
            match tail.find('"') {
                Some(end) => {
                    out.push(tail[..end].to_owned());
                    rest = &tail[end + 1..];
                }
                None => break,
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn draft_for(&self, prompt: &str) -> String {
        let sources = Self::scan_values(prompt, "source_id");
        let all_columns = Self::scan_values(prompt, "column");
        // First column of each profile block order is stable; treat columns
        // containing an id token as entity keys (mirrors the profiler).
        let is_id = |c: &str| {
            c.split(['_', '-']).any(|t| {
                matches!(
                    t.to_ascii_lowercase().as_str(),
                    "id" | "ids" | "key" | "keys" | "code" | "codes"
                )
            })
        };
        let mut toml = String::from(
            "version = 1\nconfirmed = false\norg_kind_guess = \"scripted operations\"\n\n",
        );
        for sid in &sources {
            toml.push_str(&format!(
                "[[entities]]\nname = \"group\"\nplural = \"groups\"\nid_column = \"{}\"\nsources = [\"{sid}\"]\n\n",
                all_columns.iter().find(|c| is_id(c)).map_or("", String::as_str),
            ));
        }
        for col in all_columns.iter().filter(|c| !is_id(c)) {
            toml.push_str(&format!(
                "[[metrics]]\nname = \"{col}\"\nunit = \"\"\nentity = \"group\"\nsource_column = \"{col}\"\ngood_direction = \"band\"\n\n",
            ));
        }
        toml.push_str(
            "[[suggested_coworkers]]\nid = \"analyst\"\nrole_template = \"analyst\"\ndisplay_name = \"Scripted Analyst\"\npersona = \"Calm.\"\ngreeting = \"Ready.\"\n",
        );
        toml
    }
}

#[async_trait]
impl LlmBackend for ScriptBackend {
    async fn ensure_loaded(&self, model: &ModelEntry) -> Result<()> {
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
    ) -> Result<CompletionResponse> {
        self.ensure_loaded(model).await?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        let prompt = messages.last().map(|m| m.content.as_str()).unwrap_or("");
        Ok(CompletionResponse {
            content: self.draft_for(prompt),
            tool_calls: Vec::new(),
            model: model.id.clone(),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }

    async fn stream_complete(
        &self,
        model: &ModelEntry,
        messages: &[ChatMessage],
        opts: &CompletionOptions,
        tx: Option<mpsc::UnboundedSender<StreamChunk>>,
    ) -> Result<CompletionResponse> {
        let resp = self.complete(model, messages, opts).await?;
        if let Some(sender) = tx {
            let _ = sender.send(StreamChunk::Done(resp.clone()));
        }
        Ok(resp)
    }

    async fn unload(&self) -> Result<()> {
        *self.resident.lock().unwrap() = None;
        Ok(())
    }

    async fn resident_info(&self) -> Option<ResidentModelInfo> {
        self.resident.lock().unwrap().clone()
    }
}

fn script_coordinator(calls: Arc<AtomicU64>) -> Arc<GpuCoordinator> {
    let registry = ModelRegistry {
        code: None,
        reasoning: Some(ModelEntry {
            id: "script-reasoning".into(),
            role: ModelRole::Reasoning,
            model_path: PathBuf::from("script.gguf"),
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
    GpuCoordinator::new(registry, Arc::new(ScriptBackend::new(calls)))
}

async fn spawn_discovery_daemon(
    label: &str,
    gpu: Option<Arc<GpuCoordinator>>,
) -> (
    TempDirGuard,
    String,
    String,
    AppState,
    tokio::task::JoinHandle<()>,
) {
    let tmp = TempDirGuard::new(label);
    let data_dir = tmp.path().join("space data dir");
    let workspace_root = tmp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();
    let cfg_path = tmp.path().join("sovereign.toml");
    fs::write(
        &cfg_path,
        "[server]\nbind_host = \"127.0.0.1\"\nport = 0\ndata_dir = \"./space data dir\"\nworkspace_root = \"./workspace\"\n[vault]\nenabled = true\n",
    )
    .unwrap();
    let cfg = SovereignConfig::load(Some(&cfg_path), Some(&data_dir)).unwrap();
    let audit = Arc::new(AuditStore::open(&cfg.data_dir).unwrap());
    let mut services = build_app_services(&cfg, audit, None).unwrap();
    services.gpu = gpu;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = generate_session_token();
    let state = build_app_state(cfg, token.clone(), false, addr.port(), services);
    let app = build_router(state.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (tmp, format!("http://{addr}"), token, state, handle)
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

fn add_user(state: &AppState, user_id: &str, groups: Vec<String>, token: &str) {
    state
        .users
        .add_user(
            &NewUser::new(user_id, user_id, groups, vec!["internal".to_owned()], token).unwrap(),
        )
        .unwrap();
}

fn ingest_source(state: &AppState, spec: &NewSource) {
    let vault = state.vault.as_ref().expect("vault enabled").clone();
    let sink = DaemonAuditSink(state.audit.clone());
    let caller = Caller::workstation_admin();
    vault.insert_source(&caller, spec).unwrap();
    scan_watched_folder_once(&vault, &caller, Some(&sink), spec).unwrap();
}

/// Sources CRUD with admin gating and path validation.
#[tokio::test]
async fn sources_crud_is_admin_gated_and_validated() {
    let (_tmp, base, token, state, handle) = spawn_discovery_daemon("sources_crud", None).await;
    let user_token = "cw09-sources-user-token";
    add_user(&state, "usr_ops", vec!["ops".to_owned()], user_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let user = format!("Bearer {user_token}");

    let empty: serde_json::Value = client
        .get(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty["sources"].as_array().unwrap().len(), 0);

    // Non-admin registration is forbidden with the contract message.
    let dir = _tmp.path().join("share");
    fs::create_dir_all(&dir).unwrap();
    let denied = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &user)
        .json(&serde_json::json!({"kind": "watched_folder", "location": dir, "scope": "ops"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    let body: serde_json::Value = denied.json().await.unwrap();
    assert_eq!(body["error"], "forbidden: admin required");

    // Missing directory rejected.
    let bad = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"kind": "watched_folder", "location": _tmp.path().join("nope"), "scope": "ops"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Admin registration works and round-trips through GET.
    let created = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"kind": "watched_folder", "location": dir, "scope": "ops", "labels": [], "clearance": "internal", "retention_days": 90}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let created_body: serde_json::Value = created.json().await.unwrap();
    let source_id = created_body["source"]["source_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(created_body["source"]["scope"], "ops");
    assert_eq!(created_body["source"]["clearance"], "internal");
    let listed: serde_json::Value = client
        .get(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["sources"].as_array().unwrap().len(), 1);

    // Delete is admin-gated; second delete is 404.
    let del_denied = client
        .delete(format!("{base}/api/vault/sources/{source_id}"))
        .header(AUTHORIZATION, &user)
        .send()
        .await
        .unwrap();
    assert_eq!(del_denied.status(), 403);
    let deleted = client
        .delete(format!("{base}/api/vault/sources/{source_id}"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), 200);
    let gone = client
        .delete(format!("{base}/api/vault/sources/{source_id}"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), 404);
    handle.abort();
}

/// Full wizard flow: register -> ingest -> profile -> draft (one scripted
/// call) -> confirm gates going live -> baselines serve Caller-filtered data.
#[tokio::test]
async fn wizard_flow_from_profile_to_confirmed_baselines() {
    let calls = Arc::new(AtomicU64::new(0));
    let (_tmp, base, token, state, handle) =
        spawn_discovery_daemon("wizard_flow", Some(script_coordinator(calls.clone()))).await;
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let domain_file = _tmp.path().join("space data dir/vault/domain.toml");

    // Register + ingest the manufacturing set in-process (shared vault).
    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    let created: serde_json::Value = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"kind": "watched_folder", "location": dir, "scope": "manufacturing"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let source_id = created["source"]["source_id"].as_str().unwrap().to_owned();
    let vault = state.vault.as_ref().expect("vault enabled").clone();
    let admin_caller = Caller::workstation_admin();
    let row = vault
        .get_source(&admin_caller, &source_id)
        .unwrap()
        .expect("source");
    ingest_source(
        &state,
        &NewSource {
            source_id: row.source_id,
            kind: row.kind,
            location: row.location,
            scope: row.scope,
            labels: row.labels,
            clearance: "internal".to_owned(),
            retention_days: row.retention_days,
        },
    );

    // Profile: slim wizard shape over the deterministic profile.
    let profiles: serde_json::Value = client
        .post(format!("{base}/api/discovery/profile"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"source_id": source_id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 1);
    assert_eq!(profiles["profiles"][0]["source_id"], source_id);
    assert!(profiles["profiles"][0]["entity_columns"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "machine_id"));

    // Draft: exactly one model call; nothing goes live unconfirmed.
    let draft_res: serde_json::Value = client
        .post(format!("{base}/api/discovery/draft"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"source_ids": [source_id]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!draft_res["draft"]["entities"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!draft_res["draft"]["metrics"].as_array().unwrap().is_empty());
    assert_eq!(draft_res["draft"]["confirmed"], false);
    assert!(draft_res["validation_warnings"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!domain_file.exists(), "draft must not go live unconfirmed");
    let status: serde_json::Value = client
        .get(format!("{base}/api/discovery/status"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["has_domain"], false);
    assert_eq!(status["confirmed"], false);
    assert!(status["sources_profiled"].as_u64().unwrap() >= 1);
    assert!(status["domain"].is_null());

    // Confirm (admin): persists, provisions, and flips status.
    let draft = draft_res["draft"].clone();
    let confirmed: serde_json::Value = client
        .post(format!("{base}/api/discovery/confirm"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"domain": draft}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(confirmed["confirmed"], true);
    assert_eq!(
        confirmed["coworkers_provisioned"],
        serde_json::json!(["analyst"])
    );
    assert!(domain_file.exists());
    let status: serde_json::Value = client
        .get(format!("{base}/api/discovery/status"))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["has_domain"], true);
    assert_eq!(status["confirmed"], true);
    assert_eq!(status["domain"]["confirmed"], true);

    // Baselines serve the ingested anomalies, Caller-filtered.
    let anomalies: serde_json::Value = client
        .get(format!(
            "{base}/api/discovery/baselines?scope=manufacturing"
        ))
        .header(AUTHORIZATION, &admin)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = anomalies["anomalies"].as_array().unwrap();
    assert!(!list.is_empty());
    assert!(list.iter().all(|a| a["scope"] == "manufacturing"));
    assert!(list
        .iter()
        .any(|a| a["entity"] == "M-102" && a["metric"] == "head_temp_c"));
    handle.abort();
}

/// Confirm is admin-only and rejects unknown column references.
#[tokio::test]
async fn confirm_is_admin_only_and_validates_references() {
    let (_tmp, base, token, state, handle) = spawn_discovery_daemon("confirm_gate", None).await;
    let user_token = "cw09-confirm-user-token";
    add_user(&state, "usr_ops", vec!["ops".to_owned()], user_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");
    let user = format!("Bearer {user_token}");

    let dir = _tmp.path().join("share");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("t.csv"),
        "timestamp,unit_id,temp_c\n2026-11-08T00:00:00Z,U-01,21.5\n",
    )
    .unwrap();
    let created: serde_json::Value = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"kind": "watched_folder", "location": dir, "scope": "ops"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let source_id = created["source"]["source_id"].as_str().unwrap().to_owned();
    let vault = state.vault.as_ref().expect("vault enabled").clone();
    let admin_caller = Caller::workstation_admin();
    let row = vault
        .get_source(&admin_caller, &source_id)
        .unwrap()
        .expect("source");
    ingest_source(
        &state,
        &NewSource {
            source_id: row.source_id,
            kind: row.kind,
            location: row.location,
            scope: row.scope,
            labels: row.labels,
            clearance: "internal".to_owned(),
            retention_days: row.retention_days,
        },
    );
    client
        .post(format!("{base}/api/discovery/profile"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"source_id": source_id}))
        .send()
        .await
        .unwrap();

    let good = serde_json::json!({
        "version": 1, "confirmed": false,
        "entities": [{"name": "unit", "plural": "units", "id_column": "unit_id", "sources": [source_id]}],
        "metrics": [{"name": "t", "unit": "C", "entity": "unit", "source_column": "temp_c", "good_direction": "band"}],
    });
    let user_profile = client
        .post(format!("{base}/api/discovery/profile"))
        .header(AUTHORIZATION, &user)
        .json(&serde_json::json!({"source_id": source_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(user_profile.status(), 403);

    let user_draft = client
        .post(format!("{base}/api/discovery/draft"))
        .header(AUTHORIZATION, &user)
        .json(&serde_json::json!({"source_ids": [source_id]}))
        .send()
        .await
        .unwrap();
    assert_eq!(user_draft.status(), 403);

    let denied = client
        .post(format!("{base}/api/discovery/confirm"))
        .header(AUTHORIZATION, &user)
        .json(&serde_json::json!({"domain": good}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    let body: serde_json::Value = denied.json().await.unwrap();
    assert_eq!(body["error"], "forbidden: admin required");

    let user_status: serde_json::Value = client
        .get(format!("{base}/api/discovery/status"))
        .header(AUTHORIZATION, &user)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        user_status["domain"].is_null(),
        "non-admin must not receive full admin domain schema"
    );

    let bad = serde_json::json!({
        "version": 1, "confirmed": false,
        "entities": [{"name": "unit", "plural": "units", "id_column": "nope", "sources": [source_id]}],
        "metrics": [],
    });
    let rejected = client
        .post(format!("{base}/api/discovery/confirm"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"domain": bad}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 400);

    let confirmed = client
        .post(format!("{base}/api/discovery/confirm"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"domain": good}))
        .send()
        .await
        .unwrap();
    assert_eq!(confirmed.status(), 200);
    handle.abort();
}

/// Draft without a configured GPU coordinator is 503, not a hang.
#[tokio::test]
async fn draft_without_gpu_is_unavailable() {
    let (_tmp, base, token, _state, handle) = spawn_discovery_daemon("draft_nogpu", None).await;
    let client = reqwest::Client::new();
    let res = client
        .post(format!("{base}/api/discovery/draft"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 503);
    handle.abort();
}

/// Baselines and sources honor Caller scope isolation over HTTP.
#[tokio::test]
async fn discovery_reads_obey_caller_isolation() {
    let (_tmp, base, token, state, handle) = spawn_discovery_daemon("discovery_acl", None).await;
    let mfg_token = "cw09-acl-mfg-token";
    let out_token = "cw09-acl-out-token";
    add_user(
        &state,
        "usr_mfg",
        vec!["manufacturing".to_owned()],
        mfg_token,
    );
    add_user(&state, "usr_out", vec!["other".to_owned()], out_token);
    let client = reqwest::Client::new();
    let admin = format!("Bearer {token}");

    let dir = _tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);
    let created: serde_json::Value = client
        .post(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, &admin)
        .json(&serde_json::json!({"kind": "watched_folder", "location": dir, "scope": "manufacturing"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let source_id = created["source"]["source_id"].as_str().unwrap().to_owned();
    let vault = state.vault.as_ref().expect("vault enabled").clone();
    let admin_caller = Caller::workstation_admin();
    let row = vault
        .get_source(&admin_caller, &source_id)
        .unwrap()
        .expect("source");
    ingest_source(
        &state,
        &NewSource {
            source_id: row.source_id,
            kind: row.kind,
            location: row.location,
            scope: row.scope,
            labels: row.labels,
            clearance: "internal".to_owned(),
            retention_days: row.retention_days,
        },
    );

    let seen: serde_json::Value = client
        .get(format!(
            "{base}/api/discovery/baselines?scope=manufacturing"
        ))
        .header(AUTHORIZATION, format!("Bearer {mfg_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!seen["anomalies"].as_array().unwrap().is_empty());
    let hidden: serde_json::Value = client
        .get(format!(
            "{base}/api/discovery/baselines?scope=manufacturing"
        ))
        .header(AUTHORIZATION, format!("Bearer {out_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(hidden["anomalies"].as_array().unwrap().is_empty());
    let hidden_sources: serde_json::Value = client
        .get(format!("{base}/api/vault/sources"))
        .header(AUTHORIZATION, format!("Bearer {out_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(hidden_sources["sources"].as_array().unwrap().is_empty());
    handle.abort();
}

/// Guard for `C:\maos-sovereign-wt\gpu.lock`: atomic create, holder stamp,
/// stale-lock recovery, delete-on-drop.
struct GpuLockGuard {
    path: PathBuf,
}

impl GpuLockGuard {
    fn acquire(label: &str) -> Self {
        let path = PathBuf::from(GPU_LOCK_PATH);
        let parent = path.parent().expect("lock parent");
        assert!(
            parent.is_dir(),
            "gpu.lock directory missing: {}",
            parent.display()
        );
        let fresh = || match fs::metadata(&path).and_then(|m| m.modified()) {
            Ok(modified) => match modified.elapsed() {
                Ok(age) => age < std::time::Duration::from_secs(30 * 60),
                Err(_) => true,
            },
            Err(_) => false,
        };
        if path.exists() {
            if fresh() {
                let holder = fs::read_to_string(&path).unwrap_or_else(|_| "unknown".into());
                panic!("gpu.lock held (holder='{holder}')");
            }
            let _ = fs::remove_file(&path);
        }
        if let Err(e) = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            panic!("gpu.lock race lost: {e}");
        }
        let stamp = format!(
            "cw09-discovery pid={} label={label} at={:?}",
            std::process::id(),
            std::time::SystemTime::now()
        );
        fs::write(&path, stamp).expect("stamp gpu.lock");
        Self { path }
    }
}

impl Drop for GpuLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// THE one live LLM run: deterministic profile -> one completion -> validated
/// draft naming real entity and metric columns. Ignored in CI; run once with
/// `CW09_LIVE_CONFIG` pointing at a `sovereign.toml` with `[models.reasoning]`.
#[tokio::test]
#[ignore]
async fn live_discovery_draft_names_real_columns() {
    let config_path = match std::env::var("CW09_LIVE_CONFIG") {
        Ok(p) => PathBuf::from(p),
        Err(_) => {
            println!("skipping live draft: CW09_LIVE_CONFIG not set");
            return;
        }
    };
    let _lock = GpuLockGuard::acquire("live-discovery-draft");
    let tmp = TempDirGuard::new("live_draft");
    let dir = tmp.path().join("mfg");
    copy_dir_recursive(&fixtures_root().join("manufacturing"), &dir);

    let cfg = SovereignConfig::load(Some(config_path.as_path()), None).unwrap();
    let llm = sovereign::services::build_gpu_coordinator(&cfg).expect("gpu coordinator");
    let vault = sovereign_kb::vault::VaultDb::open(tmp.path().join("vault/raw.sqlite")).unwrap();
    let caller = Caller::workstation_admin();
    let spec = NewSource {
        source_id: "src_live".to_owned(),
        kind: "watched_folder".to_owned(),
        location: dir.to_string_lossy().into_owned(),
        scope: "manufacturing".to_owned(),
        labels: Vec::new(),
        clearance: "internal".to_owned(),
        retention_days: 90,
    };
    vault.insert_source(&caller, &spec).unwrap();
    let profile = sovereign_kb::vault::profile_source(&vault, &caller, "src_live", false).unwrap();
    let prompt = sovereign_kb::vault::draft_prompt(std::slice::from_ref(&profile));
    let response = llm
        .coordinator
        .complete(
            ModelRole::Reasoning,
            sovereign_llm::JobPriority::Interactive,
            vec![sovereign_types::ChatMessage {
                role: sovereign_types::ChatRole::User,
                content: prompt,
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            CompletionOptions {
                max_tokens: Some(1500),
                temperature: Some(0.0),
                tools: Vec::new(),
                json_schema: None,
                timeout_ms: Some(600_000),
                enable_thinking: Some(false),
                ..CompletionOptions::default()
            },
        )
        .await
        .expect("one live completion");
    llm.coordinator.shutdown().await;
    let capture = std::env::temp_dir().join("cw09_live_draft_last.txt");
    let _ = std::fs::write(&capture, &response.content);
    println!(
        "live draft response saved to {}:\n{}",
        capture.display(),
        response.content
    );
    let (domain, warnings) = sovereign_kb::vault::parse_draft_response(
        &response.content,
        std::slice::from_ref(&profile),
    )
    .expect("live draft validates");
    assert!(!domain.org_kind_guess.unwrap_or_default().trim().is_empty());
    assert!(!domain.entities.is_empty(), "warnings: {warnings:?}");
    assert!(!domain.metrics.is_empty(), "warnings: {warnings:?}");
    // Entities reference entity columns; metrics reference numeric columns.
    let entity_cols: Vec<&str> = profile
        .entity_columns
        .iter()
        .map(|c| c.column.as_str())
        .collect();
    let numeric_cols: Vec<&str> = profile
        .numeric_columns
        .iter()
        .map(|c| c.column.as_str())
        .collect();
    assert!(domain
        .entities
        .iter()
        .any(|e| entity_cols.contains(&e.id_column.as_str())));
    assert!(domain
        .metrics
        .iter()
        .any(|m| numeric_cols.contains(&m.source_column.as_str())));
}
