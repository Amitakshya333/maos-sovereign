use crate::audit::AuditStore;
use crate::bots::BotPublic;
use crate::config::{IpCidr, RingMailConfig, SovereignConfig};
use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, Path as AxumPath, Query, State};
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sovereign_agent::ring::{DecisionExtras, EmailEdits, RingRuntime};
use sovereign_agent::{
    content_type_for_kind, resolve_confined_existing_path, run_agent_loop, AgentEvent, AgentLlm,
    AgentPersona, AgentRunConfig, ApprovalHub, ArtifactRegistry, CancelSignal, ToolDependencies,
};
use sovereign_ingest::{FailedFile, IngestPipeline, IngestWarning};
use sovereign_kb::{
    vault::{Caller, UserStore, VaultDb},
    SqliteKbStore,
};
use sovereign_llm::{ConfiguredModelInfo, GpuCoordinator, VramCache};
use sovereign_netmon::{LanMailTarget, SovereignNetMonitor};
use sovereign_types::{ModelRole, NetMonitor, NetStatus, SocketObservation, SovereignError};
use std::collections::HashMap;
use std::convert::Infallible;
use std::io::{IsTerminal, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<SovereignConfig>,
    pub token: String,
    pub lan_mode: bool,
    pub lan_allowed_cidrs: Arc<Vec<IpCidr>>,
    pub expected_port: u16,
    pub kb: Arc<SqliteKbStore>,
    pub users: Arc<UserStore>,
    pub pipeline: Arc<IngestPipeline>,
    pub ingest_semaphore: Arc<Semaphore>,
    pub audit: Arc<AuditStore>,
    pub bots: Arc<Vec<BotPublic>>,
    pub personas: Arc<Vec<AgentPersona>>,
    pub gpu: Option<Arc<GpuCoordinator>>,
    pub agent_llm: Option<Arc<dyn AgentLlm>>,
    pub approvals: Arc<ApprovalHub>,
    pub artifacts: Arc<ArtifactRegistry>,
    pub tool_deps: Arc<ToolDependencies>,
    pub approval_timeout: Duration,
    pub netmon_snapshot: Arc<RwLock<NetmonSnapshot>>,
    pub vram_cache: Arc<VramCache>,
    pub ring: Option<Arc<RingRuntime>>,
    pub vault: Option<Arc<VaultDb>>, // None when [vault].enabled is false or raw_db cannot open
    pub discovery_draft_lock: Arc<tokio::sync::Mutex<()>>,
    /// Cached daily briefs by `user_id|date` (built deterministically, no
    /// LLM; cleared on every digest run).
    pub brief_cache: Arc<Mutex<HashMap<String, serde_json::Value>>>,
    pub code_sessions: Arc<crate::code_api::CodeSessionStore>,
    pub chat_sessions: Arc<ChatSessionStore>,
    pub dive: Arc<crate::dive_api::DiveRuntime>,
    pub instance_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedChatMessage {
    pub id: String,
    pub sender: String,
    pub bot_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<PersistedToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<sovereign_types::Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSessionDetail {
    pub id: String,
    pub owner_user_id: String,
    pub bot_id: String,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<PersistedChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSessionSummary {
    pub id: String,
    pub owner_user_id: String,
    pub bot_id: String,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
}

impl ChatSessionDetail {
    fn summary(&self) -> ChatSessionSummary {
        ChatSessionSummary {
            id: self.id.clone(),
            owner_user_id: self.owner_user_id.clone(),
            bot_id: self.bot_id.clone(),
            title: self.title.clone(),
            pinned: self.pinned,
            archived: self.archived,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            message_count: self.messages.len(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChatSessionEntry {
    detail: ChatSessionDetail,
    #[serde(default)]
    history: Vec<sovereign_types::ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ChatSessionFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    sessions: HashMap<String, ChatSessionEntry>,
}

fn new_session_id() -> String {
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    format!("cs_{}", hex::encode(bytes))
}

fn new_message_id() -> String {
    let mut bytes = [0u8; 4];
    rand::rng().fill_bytes(&mut bytes);
    format!("m{}", hex::encode(bytes))
}

fn derive_chat_title(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "New chat".to_owned();
    }
    trimmed.chars().take(72).collect()
}

fn chat_history_from_detail(detail: &ChatSessionDetail) -> Vec<sovereign_types::ChatMessage> {
    let mut out = Vec::new();
    for m in detail.messages.iter().rev() {
        if out.len() >= 24 {
            break;
        }
        match m.sender.as_str() {
            "user" => out.push(sovereign_types::ChatMessage::new(
                sovereign_types::ChatRole::User,
                m.text.clone(),
            )),
            "bot" => out.push(sovereign_types::ChatMessage::new(
                sovereign_types::ChatRole::Assistant,
                m.text.clone(),
            )),
            _ => {}
        }
    }
    out.reverse();
    out
}

fn quarantine_corrupt_sessions_file(path: &Path) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut backup_os = path.as_os_str().to_os_string();
    backup_os.push(format!(".corrupt-{ts}"));
    let mut backup = PathBuf::from(backup_os);
    if backup.exists() {
        let mut alt_os = path.as_os_str().to_os_string();
        alt_os.push(format!(".corrupt-{ts}-{}", uuid::Uuid::new_v4().simple()));
        backup = PathBuf::from(alt_os);
    }
    match std::fs::rename(path, &backup) {
        Ok(()) => {
            tracing::warn!(
                "chat sessions: quarantined corrupt '{}' to '{}'",
                path.display(),
                backup.display()
            );
        }
        Err(e) => {
            tracing::error!(
                "chat sessions: failed to quarantine corrupt '{}' to '{}': {e}",
                path.display(),
                backup.display()
            );
        }
    }
}

#[derive(Default)]
pub struct ChatSessionStore {
    sessions: Mutex<HashMap<String, ChatSessionEntry>>,
    write_lock: Mutex<()>,
    persist_path: Option<PathBuf>,
}

struct RecordedUserTurn<'a> {
    session_id: &'a str,
    owner_user_id: &'a str,
    bot_id: &'a str,
    seed_history: &'a [sovereign_types::ChatMessage],
    user_text: &'a str,
    attachments: &'a [String],
}

impl ChatSessionStore {
    fn open_or_memory(persist_path: Option<PathBuf>) -> Self {
        let mut store = Self {
            sessions: Mutex::new(HashMap::new()),
            write_lock: Mutex::new(()),
            persist_path,
        };
        store.load_from_disk();
        store
    }

    fn load_from_disk(&mut self) {
        let Some(path) = self.persist_path.clone() else {
            return;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!("chat sessions: unreadable UTF-8 '{}': {e}", path.display());
                quarantine_corrupt_sessions_file(&path);
                return;
            }
            Err(e) => {
                tracing::warn!("chat sessions: cannot read '{}': {e}", path.display());
                return;
            }
        };
        match serde_json::from_str::<ChatSessionFile>(&text) {
            Ok(file) => {
                if let Ok(mut guard) = self.sessions.lock() {
                    *guard = file.sessions;
                }
            }
            Err(e) => {
                tracing::warn!("chat sessions: corrupt '{}': {e}", path.display());
                quarantine_corrupt_sessions_file(&path);
            }
        }
    }

    // shortcut: O(total history) full-file rewrite serialized by write_lock; move to SQLite later.
    fn persist(&self) {
        let Some(path) = self.persist_path.clone() else {
            return;
        };
        // Acquire write_lock before snapshotting sessions so concurrent writers
        // never overwrite a newer snapshot with an older one.
        let Ok(_write_guard) = self.write_lock.lock() else {
            return;
        };
        let snapshot = match self.sessions.lock() {
            Ok(guard) => ChatSessionFile {
                version: 1,
                sessions: guard.clone(),
            },
            Err(_) => return,
        };
        let text = match serde_json::to_string_pretty(&snapshot) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("chat sessions: serialize failed: {e}");
                return;
            }
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        // Atomic write: unique temp file + rename under write_lock, never a half-written sessions file.
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".tmp.{}", uuid::Uuid::new_v4().simple()));
        let tmp = PathBuf::from(tmp_os);
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path)) {
            tracing::warn!("chat sessions: cannot persist '{}': {e}", path.display());
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn is_persistent(&self) -> bool {
        self.persist_path.is_some()
    }

    fn load_for_caller(
        &self,
        session_id: &str,
        owner_user_id: &str,
        is_admin: bool,
        bot_id: &str,
    ) -> Result<Vec<sovereign_types::ChatMessage>, ()> {
        let guard = self.sessions.lock().map_err(|_| ())?;
        if let Some(entry) = guard.get(session_id) {
            if entry.detail.owner_user_id != owner_user_id && !is_admin {
                return Err(());
            }
            if entry.detail.bot_id == bot_id {
                return Ok(entry.history.clone());
            }
        }
        Ok(Vec::new())
    }

    fn record_user_and_assistant(
        &self,
        turn: RecordedUserTurn<'_>,
        assistant: RecordedAssistant,
    ) {
        let now = sovereign_agent::ring::now_utc_rfc3339();
        if let Ok(mut guard) = self.sessions.lock() {
            let entry = guard
                .entry(turn.session_id.to_owned())
                .or_insert_with(|| ChatSessionEntry {
                    detail: ChatSessionDetail {
                        id: turn.session_id.to_owned(),
                        owner_user_id: turn.owner_user_id.to_owned(),
                        bot_id: turn.bot_id.to_owned(),
                        title: derive_chat_title(turn.user_text),
                        pinned: false,
                        archived: false,
                        created_at: now.clone(),
                        updated_at: now.clone(),
                        messages: Vec::new(),
                    },
                    history: turn.seed_history.to_vec(),
                });
            if entry.detail.bot_id != turn.bot_id {
                entry.detail.bot_id = turn.bot_id.to_owned();
                entry.history = turn.seed_history.to_vec();
            }
            entry.detail.messages.push(PersistedChatMessage {
                id: new_message_id(),
                sender: "user".to_owned(),
                bot_id: turn.bot_id.to_owned(),
                text: turn.user_text.to_owned(),
                thinking: None,
                attachments: turn.attachments.to_vec(),
                tool_calls: Vec::new(),
                artifacts: Vec::new(),
                meta: None,
                created_at: now.clone(),
            });
            entry.detail.messages.push(PersistedChatMessage {
                id: new_message_id(),
                sender: assistant.sender,
                bot_id: turn.bot_id.to_owned(),
                text: assistant.text,
                thinking: assistant.thinking,
                attachments: Vec::new(),
                tool_calls: assistant.tool_calls,
                artifacts: assistant.artifacts,
                meta: assistant.meta,
                created_at: now.clone(),
            });
            if entry.detail.messages.len() > 100 {
                let excess = entry.detail.messages.len() - 100;
                entry.detail.messages.drain(..excess);
            }
            entry.history.push(sovereign_types::ChatMessage::new(
                sovereign_types::ChatRole::User,
                turn.user_text,
            ));
            if assistant.for_history {
                entry.history.push(sovereign_types::ChatMessage::new(
                    sovereign_types::ChatRole::Assistant,
                    assistant.history_text,
                ));
            }
            if entry.history.len() > 24 {
                let excess = entry.history.len() - 24;
                entry.history.drain(..excess);
            }
            entry.detail.updated_at = now;
        }
        self.persist();
    }

    fn list_for_caller(
        &self,
        user_id: &str,
        is_admin: bool,
        q: Option<&str>,
        archived: Option<bool>,
    ) -> Vec<ChatSessionSummary> {
        let needle = q
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let mut out = Vec::new();
        if let Ok(guard) = self.sessions.lock() {
            for entry in guard.values() {
                let d = &entry.detail;
                if d.owner_user_id != user_id && !is_admin {
                    continue;
                }
                if let Some(want_archived) = archived {
                    if d.archived != want_archived {
                        continue;
                    }
                }
                if let Some(ref n) = needle {
                    let mut hit = d.title.to_ascii_lowercase().contains(n)
                        || d.bot_id.to_ascii_lowercase().contains(n);
                    if !hit {
                        hit = d.messages.iter().any(|m| {
                            m.text.to_ascii_lowercase().contains(n)
                                || m.attachments.iter().any(|a| a.to_ascii_lowercase().contains(n))
                        });
                    }
                    if !hit {
                        continue;
                    }
                }
                out.push(d.summary());
            }
        }
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    fn get_for_caller(
        &self,
        session_id: &str,
        user_id: &str,
        is_admin: bool,
    ) -> Option<ChatSessionDetail> {
        let guard = self.sessions.lock().ok()?;
        let entry = guard.get(session_id)?;
        if entry.detail.owner_user_id != user_id && !is_admin {
            return None;
        }
        Some(entry.detail.clone())
    }

    fn patch_session(
        &self,
        session_id: &str,
        user_id: &str,
        is_admin: bool,
        patch: &PatchChatSessionBody,
    ) -> Result<Option<ChatSessionDetail>, String> {
        let mut guard = self
            .sessions
            .lock()
            .map_err(|e| format!("store lock failed: {e}"))?;
        let Some(entry) = guard.get_mut(session_id) else {
            return Ok(None);
        };
        if entry.detail.owner_user_id != user_id && !is_admin {
            return Ok(None);
        }
        if let Some(ref t) = patch.title {
            let trimmed = t.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 120 {
                return Err("session title must be 1..=120 chars".to_owned());
            }
            entry.detail.title = trimmed.to_owned();
        }
        if let Some(p) = patch.pinned {
            entry.detail.pinned = p;
        }
        if let Some(a) = patch.archived {
            entry.detail.archived = a;
        }
        if let Some(count) = patch.truncate_to_count {
            // Keep the most recent `count` display messages.
            if entry.detail.messages.len() > count {
                let excess = entry.detail.messages.len() - count;
                entry.detail.messages.drain(..excess);
            }
            entry.history = chat_history_from_detail(&entry.detail);
        }
        entry.detail.updated_at = sovereign_agent::ring::now_utc_rfc3339();
        let detail = entry.detail.clone();
        drop(guard);
        self.persist();
        Ok(Some(detail))
    }

    fn delete_session(&self, session_id: &str, user_id: &str, is_admin: bool) -> bool {
        let removed = match self.sessions.lock() {
            Ok(mut guard) => match guard.get(session_id) {
                Some(entry) if entry.detail.owner_user_id == user_id || is_admin => {
                    guard.remove(session_id).is_some()
                }
                _ => false,
            },
            Err(_) => false,
        };
        if removed {
            self.persist();
        }
        removed
    }
}

struct RecordedAssistant {
    sender: String,
    text: String,
    history_text: String,
    for_history: bool,
    thinking: Option<String>,
    tool_calls: Vec<PersistedToolCall>,
    artifacts: Vec<sovereign_types::Artifact>,
    meta: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetmonSnapshot {
    pub root_pid: u32,
    pub net_status: NetStatus,
    pub observations: Vec<SocketObservation>,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    mode: &'static str,
    instance_id: String,
}

#[derive(Debug, Serialize)]
struct StatusResponse {
    model_resident: Option<String>,
    model_role: Option<String>,
    gpu_queue_depth: usize,
    vram_used_mb: Option<u64>,
    vram_total_mb: Option<u64>,
    net_status: NetStatus,
    audit_ok: bool,
    sandbox_tier: &'static str,
    kb_mode: &'static str,
}

#[derive(Debug, Serialize)]
struct ModelsResponse {
    models: Vec<ConfiguredModelInfo>,
    model_resident: Option<String>,
    model_role: Option<String>,
    gpu_queue_depth: usize,
    vram_used_mb: Option<u64>,
    vram_total_mb: Option<u64>,
}

#[derive(Debug, Serialize)]
struct KbStatusResponse {
    kb_mode: &'static str,
    doc_count: usize,
    chunk_count: usize,
    vector_count: usize,
    requires_review_count: usize,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IngestBody {
    path: String,
}

#[derive(Debug, Serialize)]
struct IngestApiResponse {
    ok: bool,
    ingested_docs: usize,
    requires_review_count: usize,
    failed_files: Vec<FailedFile>,
    warnings: Vec<IngestWarning>,
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    since: Option<u64>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct AuditVerifyQuery {
    #[serde(default)]
    full: Option<bool>,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

/// RAII guard that removes `daemon.token` on clean shutdown so stale tokens do not persist.
pub struct TokenFileGuard {
    path: PathBuf,
}

impl TokenFileGuard {
    pub fn write_new(path: PathBuf, token: &str) -> sovereign_types::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                sovereign_types::SovereignError::Io(format!(
                    "failed to create token directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|e| {
            sovereign_types::SovereignError::Io(format!(
                "failed to write daemon token '{}': {e}",
                path.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|e| {
                    sovereign_types::SovereignError::Io(format!(
                        "failed to secure daemon token '{}': {e}",
                        path.display()
                    ))
                })?;
        }
        file.write_all(format!("{token}\n").as_bytes())
            .map_err(|e| {
                sovereign_types::SovereignError::Io(format!(
                    "failed to write daemon token '{}': {e}",
                    path.display()
                ))
            })?;
        Ok(Self { path })
    }
}

impl Drop for TokenFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn current_sandbox_tier() -> &'static str {
    if cfg!(windows) {
        "appcontainer"
    } else if cfg!(target_os = "linux") {
        "bwrap"
    } else {
        "unavailable"
    }
}

#[derive(Clone)]
pub struct AppServices {
    pub kb: Arc<SqliteKbStore>,
    pub users: Arc<UserStore>,
    pub pipeline: Arc<IngestPipeline>,
    pub audit: Arc<AuditStore>,
    pub bots: Vec<BotPublic>,
    pub personas: Vec<AgentPersona>,
    pub gpu: Option<Arc<GpuCoordinator>>,
    pub agent_llm: Option<Arc<dyn AgentLlm>>,
    pub approvals: Arc<ApprovalHub>,
    pub artifacts: Arc<ArtifactRegistry>,
    pub tool_deps: Arc<ToolDependencies>,
    pub approval_timeout: Duration,
    pub ring: Option<Arc<RingRuntime>>,
}

pub fn build_app_state(
    config: SovereignConfig,
    token: String,
    lan_mode: bool,
    expected_port: u16,
    services: AppServices,
) -> AppState {
    let root_pid = std::process::id();
    let initial_net = SovereignNetMonitor::new().snapshot(root_pid);
    let observations = extract_observations(&initial_net);
    let lan_allowed_cidrs = Arc::new(config.lan_allowed_cidrs.clone());
    let vault = if config.vault.enabled {
        match VaultDb::open(&config.vault.raw_db) {
            Ok(db) => Some(Arc::new(db)),
            Err(e) => {
                tracing::warn!(
                    "vault api disabled: cannot open {}: {e}",
                    config.vault.raw_db.display()
                );
                None
            }
        }
    } else {
        None
    };
    let chat_persist_path = services
        .artifacts
        .artifacts_dir()
        .parent()
        .map(|data_dir| data_dir.join("chat_sessions.json"));
    let dive = Arc::new(crate::dive_api::DiveRuntime::build(
        &config.dive,
        &config.voice,
        services.gpu.clone(),
        services.approvals.clone(),
        Some(Arc::new(services.audit.log())),
    ));
    AppState {
        config: Arc::new(config),
        token,
        lan_mode,
        lan_allowed_cidrs,
        expected_port,
        kb: services.kb,
        users: services.users,
        pipeline: services.pipeline,
        ingest_semaphore: Arc::new(Semaphore::new(1)),
        audit: services.audit,
        bots: Arc::new(services.bots),
        personas: Arc::new(services.personas),
        gpu: services.gpu,
        agent_llm: services.agent_llm,
        approvals: services.approvals,
        artifacts: services.artifacts,
        tool_deps: services.tool_deps,
        approval_timeout: services.approval_timeout,
        netmon_snapshot: Arc::new(RwLock::new(NetmonSnapshot {
            root_pid,
            net_status: initial_net,
            observations,
        })),
        vram_cache: Arc::new(VramCache::default()),
        ring: services.ring,
        vault,
        discovery_draft_lock: Arc::new(tokio::sync::Mutex::new(())),
        brief_cache: Arc::new(Mutex::new(HashMap::new())),
        code_sessions: Arc::new(crate::code_api::CodeSessionStore::default()),
        chat_sessions: Arc::new(ChatSessionStore::open_or_memory(chat_persist_path)),
        dive,
        instance_id: uuid::Uuid::new_v4().to_string(),
    }
}

pub fn build_router(state: AppState) -> Router {
    let web_dist = state.config.web_gui_dist.clone();
    let api_protected = Router::new()
        .route("/status", get(get_status))
        .route("/models", get(get_models))
        .route("/models/load", post(post_models_load))
        .route("/bots", get(get_bots))
        .route("/kb/status", get(get_kb_status))
        .route("/kb/search", get(get_kb_search))
        .route("/kb/ingest", post(post_kb_ingest))
        .route("/audit", get(get_audit))
        .route("/audit/verify", get(get_audit_verify))
        .route("/netmon", get(get_netmon))
        .route("/chat", post(post_chat))
        .route("/chat/sessions", get(get_chat_sessions))
        .route(
            "/chat/sessions/{id}",
            get(get_chat_session)
                .patch(patch_chat_session)
                .delete(delete_chat_session),
        )
        .route("/approvals", get(get_approvals))
        .route("/approvals/{id}", post(post_approval))
        .route("/artifacts", get(get_artifacts))
        .route("/artifacts/{id}", get(get_artifact))
        .nest("/ring", crate::ring_api::router(state.clone()))
        .merge(crate::ring_api::coworker_router(state.clone()))
        .merge(crate::vault_api::router())
        .merge(crate::code_api::router())
        .merge(crate::dive_api::router(state.clone()))
        .fallback(api_not_found)
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let mut router = Router::new()
        .route("/api/health", get(get_health))
        .route("/health", get(get_health))
        .route(
            "/api/ring/mail/relay",
            post(crate::ring_mail_relay::relay_receiver),
        )
        .nest("/api", api_protected)
        .with_state(state.clone());

    if web_dist.is_dir() {
        let index = web_dist.join("index.html");
        let serve = ServeDir::new(&web_dist).fallback(ServeFile::new(index));
        router = router.fallback_service(serve);
    } else {
        router = router.fallback(get(missing_gui_fallback));
    }

    router
        .layer(middleware::from_fn(apply_security_headers))
        .layer(middleware::from_fn_with_state(
            state,
            enforce_host_and_origin,
        ))
}

fn parse_mail_peer_port(base_url: &str) -> u16 {
    let default_port = if base_url.starts_with("http://") {
        80
    } else {
        443
    };
    let rest = base_url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(base_url);
    let hostport = rest.split('/').next().unwrap_or(rest);
    let port_text = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped
            .split_once(']')
            .and_then(|(_, tail)| tail.strip_prefix(':'))
    } else {
        hostport.rsplit_once(':').map(|(_, p)| p)
    };
    port_text
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(default_port)
}

/// Build netmon LAN mail targets from `[ring.mail]` config: the allowed
/// host CIDRs (with every configured mail port) plus each enabled peer's
/// CIDR/port. Entries LanMailTarget rejects (public / over-broad) are
/// skipped with a warning — config load already rejects the dangerous
/// shapes, so this is defense in depth.
fn lan_mail_targets(mail_cfg: &RingMailConfig) -> Vec<LanMailTarget> {
    let mut targets = Vec::new();
    let ports = mail_cfg.mail_target_ports();
    if !ports.is_empty() {
        for cidr in &mail_cfg.allowed_host_cidrs {
            match LanMailTarget::parse(&cidr.to_cidr_string(), ports.clone()) {
                Ok(target) => targets.push(target),
                Err(e) => tracing::warn!(
                    "skipping ring.mail.allowed_host_cidrs entry {}: {e}",
                    cidr.to_cidr_string()
                ),
            }
        }
    }
    for peer in &mail_cfg.peers {
        if !peer.enabled {
            continue;
        }
        let port = parse_mail_peer_port(&peer.base_url);
        if let Ok(target) = LanMailTarget::parse(&peer.cidr.to_cidr_string(), vec![port]) {
            targets.push(target);
        }
    }
    targets
}

fn spawn_netmon_task(
    net_state: Arc<RwLock<NetmonSnapshot>>,
    lan_targets: Vec<LanMailTarget>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let monitor = SovereignNetMonitor::new_with_allowed(lan_targets);
        let pid = std::process::id();
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            let status = monitor.snapshot(pid);
            let observations = extract_observations(&status);
            if let Ok(mut guard) = net_state.write() {
                guard.net_status = status;
                guard.observations = observations;
            }
        }
    })
}

pub struct EmbeddedDaemon {
    pub base_url: String,
    pub token: String,
    pub port: u16,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl EmbeddedDaemon {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }
}

fn configured_bind_addr(host: &str, port: u16) -> sovereign_types::Result<SocketAddr> {
    let ip = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        host.parse::<IpAddr>()
            .map_err(|e| SovereignError::InvalidInput(format!("invalid bind host '{host}': {e}")))?
    };
    if !ip.is_loopback() {
        return Err(SovereignError::PolicyDenied(format!(
            "bind host '{host}' is not loopback; use --lan for explicit LAN access"
        )));
    }
    Ok(SocketAddr::new(ip, port))
}

fn daemon_bind_error(addr: SocketAddr, error: std::io::Error) -> SovereignError {
    if error.kind() == std::io::ErrorKind::AddrInUse {
        SovereignError::Unavailable(format!(
            "a daemon is already running or owns bind address {addr}; refusing a second daemon"
        ))
    } else {
        SovereignError::Io(format!("failed binding daemon on {addr}: {error}"))
    }
}

/// Start a silent loopback daemon in the background (for `sovereign tui`) and return a handle
/// that shuts down `axum`, `netmon`, `GpuCoordinator`, and cleans up `daemon.token`.
pub async fn start_embedded_daemon(
    config: SovereignConfig,
    port_override: Option<u16>,
    services: AppServices,
) -> sovereign_types::Result<EmbeddedDaemon> {
    let port = port_override.unwrap_or(config.port);
    let addr = configured_bind_addr(&config.bind_host, port)?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| daemon_bind_error(addr, e))?;
    let actual_addr = listener.local_addr().map_err(|e| {
        sovereign_types::SovereignError::Io(format!("failed reading local bind addr: {e}"))
    })?;

    let token = generate_session_token();
    let token_guard = TokenFileGuard::write_new(config.token_path(), &token)?;

    let _ = services.audit.append(serde_json::json!({
        "kind": "daemon_started",
        "mode": "loopback_tui",
        "bind": actual_addr.to_string(),
        "kb_mode": config.kb_mode(),
    }))?;

    if let Some(ref ring) = services.ring {
        ring.startup().await.map_err(|e| e.to_sovereign_error())?;
        if services.gpu.is_some() {
            let ring = Arc::clone(ring);
            tokio::spawn(async move { ring.prewarm().await });
        }
    }

    let vault_cfg = config.vault.clone();
    let vault_audit = services.audit.clone();

    let state = build_app_state(config, token.clone(), false, actual_addr.port(), services);
    let netmon_task = spawn_netmon_task(
        state.netmon_snapshot.clone(),
        lan_mail_targets(&state.config.ring.mail),
    );
    let vault_scheduler = crate::services::maybe_start_vault_scheduler(&vault_cfg, vault_audit);

    let shutdown_gpu = state.gpu.clone();
    let shutdown_code_sessions = Arc::clone(&state.code_sessions);
    let shutdown_code_sessions_on_signal = Arc::clone(&shutdown_code_sessions);
    let app = build_router(state);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        let _token_guard = token_guard;
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            shutdown_code_sessions_on_signal.kill_terminals();
        })
        .await;
        shutdown_code_sessions.kill_terminals();
        netmon_task.abort();
        if let Some(scheduler) = vault_scheduler {
            scheduler.shutdown().await;
        }
        if let Some(gpu) = shutdown_gpu {
            gpu.shutdown().await;
        }
    });

    Ok(EmbeddedDaemon {
        base_url: format!("http://{}:{}", actual_addr.ip(), actual_addr.port()),
        token,
        port: actual_addr.port(),
        shutdown_tx: Some(shutdown_tx),
        handle: Some(handle),
    })
}

pub async fn run_daemon(
    config: SovereignConfig,
    lan_mode: bool,
    port_override: Option<u16>,
    services: AppServices,
) -> sovereign_types::Result<()> {
    if lan_mode && config.lan_allowed_cidrs.is_empty() {
        return Err(SovereignError::PolicyDenied(
            "refusing --lan mode without [server].lan_allowed_cidrs configured (e.g. lan_allowed_cidrs = [\"192.168.1.0/24\"])".to_owned(),
        ));
    }

    let port = port_override.unwrap_or(config.port);
    let addr = if lan_mode {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)
    } else {
        configured_bind_addr(&config.bind_host, port)?
    };

    if lan_mode {
        tracing::warn!(
            cidr_count = config.lan_allowed_cidrs.len(),
            "LAN mode active over UNENCRYPTED plain HTTP; traffic and bearer tokens are not protected by TLS"
        );
        eprintln!(
            "WARNING: --lan mode serves UNENCRYPTED plain HTTP over the network ({} allowed CIDR block(s)); Bearer tokens and chat traffic are NOT encrypted by TLS.",
            config.lan_allowed_cidrs.len()
        );
    }

    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| daemon_bind_error(addr, e))?;
    let actual_addr = listener.local_addr().map_err(|e| {
        sovereign_types::SovereignError::Io(format!("failed reading local bind addr: {e}"))
    })?;

    let token = generate_session_token();
    let token_path = config.token_path();
    let _token_guard = TokenFileGuard::write_new(token_path.clone(), &token)?;

    let _ = services.audit.append(serde_json::json!({
        "kind": "daemon_started",
        "mode": if lan_mode { "lan" } else { "loopback" },
        "bind": actual_addr.to_string(),
        "kb_mode": config.kb_mode(),
    }))?;

    if let Some(ref ring) = services.ring {
        ring.startup().await.map_err(|e| e.to_sovereign_error())?;
        if services.gpu.is_some() {
            let ring = Arc::clone(ring);
            tokio::spawn(async move { ring.prewarm().await });
        }
    }

    let vault_cfg = config.vault.clone();
    let vault_audit = services.audit.clone();

    let state = build_app_state(
        config,
        token.clone(),
        lan_mode,
        actual_addr.port(),
        services,
    );

    let netmon_task = spawn_netmon_task(
        state.netmon_snapshot.clone(),
        lan_mail_targets(&state.config.ring.mail),
    );
    let vault_scheduler = crate::services::maybe_start_vault_scheduler(&vault_cfg, vault_audit);

    let display_host = if lan_mode {
        "127.0.0.1".to_owned()
    } else {
        actual_addr.ip().to_string()
    };
    println!(
        "MAOS Sovereign daemon listening on {}",
        format_daemon_url(
            &display_host,
            actual_addr.port(),
            &token,
            !lan_mode && std::io::stdout().is_terminal(),
        )
    );
    if lan_mode {
        println!(
            "LAN mode enabled: read the bearer token from {}",
            token_path.display()
        );
    }
    let _ = std::io::stdout().flush();

    let shutdown_gpu = state.gpu.clone();
    let shutdown_code_sessions = Arc::clone(&state.code_sessions);
    let shutdown_code_sessions_on_signal = Arc::clone(&shutdown_code_sessions);
    let app = build_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        shutdown_code_sessions_on_signal.kill_terminals();
    })
    .await
    .map_err(|e| sovereign_types::SovereignError::Internal(format!("daemon serve error: {e}")))?;

    shutdown_code_sessions.kill_terminals();
    netmon_task.abort();
    if let Some(scheduler) = vault_scheduler {
        scheduler.shutdown().await;
    }
    if let Some(gpu) = shutdown_gpu {
        gpu.shutdown().await;
    }
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn extract_observations(status: &NetStatus) -> Vec<SocketObservation> {
    match status {
        NetStatus::Violation(list) | NetStatus::LanScoped(list) => list.clone(),
        NetStatus::Clean | NetStatus::MonitorError(_) => Vec::new(),
    }
}

pub fn check_lan_client_ip(cidrs: &[IpCidr], ip: IpAddr) -> bool {
    !cidrs.is_empty() && cidrs.iter().any(|cidr| cidr.contains(ip))
}

/// Relay-receiver bypass for `enforce_host_and_origin`: a peer source
/// inside any enabled peer CIDR may reach `POST /api/ring/mail/relay`
/// even when LAN mode is off (the listener is loopback/LAN-bound either
/// way). Every other route keeps the strict host/origin + LAN checks,
/// and the receiver itself re-verifies CIDR + HMAC before delivering.
pub(crate) fn relay_peer_source_allowed(
    mail_cfg: &RingMailConfig,
    source_ip: Option<IpAddr>,
) -> bool {
    if !mail_cfg.relay_enabled {
        return false;
    }
    let Some(ip) = source_ip else {
        return false;
    };
    mail_cfg
        .peers
        .iter()
        .filter(|p| p.enabled)
        .any(|p| p.cidr.contains(ip))
}

async fn enforce_host_and_origin(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if req.uri().path() == "/api/ring/mail/relay" {
        let client_ip = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        if relay_peer_source_allowed(&state.config.ring.mail, client_ip) {
            return next.run(req).await;
        }
    }
    if state.lan_mode {
        let client_ip = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        let allowed = client_ip.is_some_and(|ip| check_lan_client_ip(&state.lan_allowed_cidrs, ip));
        if !allowed {
            return (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: "forbidden_client_ip".to_owned(),
                }),
            )
                .into_response();
        }
    } else {
        let host_ok = req
            .headers()
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|h| is_loopback_host(h, state.expected_port));
        if !host_ok {
            return (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: "forbidden_host".to_owned(),
                }),
            )
                .into_response();
        }

        if let Some(origin_val) = req.headers().get(ORIGIN) {
            let origin_ok = origin_val.to_str().ok().is_some_and(is_allowed_origin);
            if !origin_ok {
                return (
                    StatusCode::FORBIDDEN,
                    Json(ErrorBody {
                        error: "forbidden_origin".to_owned(),
                    }),
                )
                    .into_response();
            }
        }
    }

    next.run(req).await
}

async fn require_auth(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let provided = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    match provided {
        Some(token) => match resolve_caller_from_token(&state.users, &state.token, token) {
            Some(caller) => {
                req.extensions_mut().insert(caller);
                next.run(req).await
            }
            None => unauthorized_response(),
        },
        None => unauthorized_response(),
    }
}

/// Resolve the request Caller: the daemon session token maps to the workstation
/// admin; any other bearer token resolves through `ring_users`.
pub fn resolve_caller_from_token(
    users: &UserStore,
    daemon_token: &str,
    provided: &str,
) -> Option<Caller> {
    if constant_time_eq(provided.as_bytes(), daemon_token.as_bytes()) {
        return Some(Caller::workstation_admin());
    }
    match users.find_by_token(provided) {
        Ok(Some(record)) if record.enabled => Some(record.to_caller()),
        _ => None,
    }
}

fn unauthorized_response() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(ErrorBody {
            error: "unauthorized".to_owned(),
        }),
    )
        .into_response()
}

async fn apply_security_headers(req: Request<Body>, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    insert_header(headers, "x-content-type-options", "nosniff");
    insert_header(headers, "x-frame-options", "DENY");
    insert_header(headers, "referrer-policy", "no-referrer");
    insert_header(
        headers,
        "content-security-policy",
        "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; object-src 'none'; frame-ancestors 'none'",
    );
    resp
}

fn insert_header(headers: &mut HeaderMap, name: &'static str, val: &'static str) {
    if let Ok(hv) = HeaderValue::from_str(val) {
        headers.insert(name, hv);
    }
}

pub fn is_loopback_host(raw_host: &str, expected_port: u16) -> bool {
    let trimmed = raw_host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    let (host_part, port_part) = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.split_once(']') {
            Some((addr, after)) => {
                let port = after.strip_prefix(':');
                if !after.is_empty() && port.is_none() {
                    return false;
                }
                (addr, port)
            }
            None => return false,
        }
    } else if let Some((h, p)) = trimmed.rsplit_once(':') {
        (h, Some(p))
    } else {
        (trimmed.as_str(), None)
    };

    if !matches!(host_part, "127.0.0.1" | "localhost" | "::1") {
        return false;
    }

    match port_part {
        None => true,
        Some(p) => p.parse::<u16>().is_ok_and(|parsed| parsed == expected_port),
    }
}

pub fn is_allowed_origin(raw_origin: &str) -> bool {
    let trimmed = raw_origin.trim();
    if trimmed.eq_ignore_ascii_case("tauri://localhost") {
        return true;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else {
        return false;
    };

    if rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return false;
    }
    let host_only = if let Some(bracketed) = rest.strip_prefix('[') {
        let Some((addr, after)) = bracketed.split_once(']') else {
            return false;
        };
        if !after.is_empty() {
            let Some(p) = after.strip_prefix(':') else {
                return false;
            };
            if p.parse::<u16>().is_err() {
                return false;
            }
        }
        addr.to_ascii_lowercase()
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        if p.parse::<u16>().is_err() {
            return false;
        }
        h.to_ascii_lowercase()
    } else {
        rest.to_ascii_lowercase()
    };

    matches!(
        host_only.as_str(),
        "127.0.0.1" | "localhost" | "::1" | "tauri.localhost"
    )
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

async fn get_health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        mode: if state.lan_mode { "lan" } else { "loopback" },
        instance_id: state.instance_id.clone(),
    })
}

async fn get_status(State(state): State<AppState>) -> Json<StatusResponse> {
    let audit = state.audit.clone();
    let vram_cache = state.vram_cache.clone();
    let (audit_res, vram) = tokio::join!(
        tokio::task::spawn_blocking(move || audit.verify_incremental().ok),
        vram_cache.get()
    );
    let audit_ok = audit_res.unwrap_or(false);

    let net_status = state
        .netmon_snapshot
        .read()
        .map(|g| g.net_status.clone())
        .unwrap_or_else(|_| NetStatus::MonitorError("netmon lock poisoned".to_owned()));

    let gpu_snapshot = state.gpu.as_ref().map(|g| g.status());
    let model_resident = gpu_snapshot.as_ref().and_then(|s| s.model_resident.clone());
    let model_role = gpu_snapshot
        .as_ref()
        .and_then(|s| s.model_role.map(model_role_label));
    let gpu_queue_depth = gpu_snapshot.map(|s| s.queue_depth).unwrap_or(0);

    Json(StatusResponse {
        model_resident,
        model_role,
        gpu_queue_depth,
        vram_used_mb: vram.map(|v| v.used_mb),
        vram_total_mb: vram.map(|v| v.total_mb),
        net_status,
        audit_ok,
        sandbox_tier: current_sandbox_tier(),
        kb_mode: state.config.kb_mode(),
    })
}

fn model_role_label(role: ModelRole) -> String {
    match role {
        ModelRole::Code => "code".to_owned(),
        ModelRole::Reasoning => "reasoning".to_owned(),
        ModelRole::Vision => "vision".to_owned(),
    }
}

async fn get_bots(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "bots": state.bots.as_ref() }))
}

async fn get_models(State(state): State<AppState>) -> Json<ModelsResponse> {
    let vram = state.vram_cache.get().await;
    let models = state
        .gpu
        .as_ref()
        .map(|g| g.configured_models())
        .unwrap_or_default();
    let gpu_snapshot = state.gpu.as_ref().map(|g| g.status());
    let model_resident = gpu_snapshot.as_ref().and_then(|s| s.model_resident.clone());
    let model_role = gpu_snapshot
        .as_ref()
        .and_then(|s| s.model_role.map(model_role_label));
    let gpu_queue_depth = gpu_snapshot.map(|s| s.queue_depth).unwrap_or(0);

    Json(ModelsResponse {
        models,
        model_resident,
        model_role,
        gpu_queue_depth,
        vram_used_mb: vram.map(|v| v.used_mb),
        vram_total_mb: vram.map(|v| v.total_mb),
    })
}

#[derive(Debug, Deserialize)]
struct LoadModelBody {
    model_id: String,
}

async fn post_models_load(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<LoadModelBody>,
) -> Response {
    if !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: admin required to load models",
        );
    }
    let model_id = body.model_id.trim().to_owned();
    if model_id.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "model_id must not be empty");
    }
    let Some(ref gpu) = state.gpu else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ErrorBody {
                error: "Local GPU runtime is not configured in sovereign.toml".to_owned(),
            }),
        )
            .into_response();
    };
    match gpu.load_model(&model_id).await {
        Ok(model) => {
            let status = gpu.status();
            Json(serde_json::json!({
                "ok": true,
                "model": model,
                "model_resident": status.model_resident,
                "model_role": status.model_role.map(model_role_label),
            }))
            .into_response()
        }
        Err(SovereignError::Unavailable(msg)) => {
            let status = if msg.contains("is not configured in sovereign.toml") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            (status, Json(ErrorBody { error: msg })).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_kb_status(State(state): State<AppState>) -> Response {
    let kb = Arc::clone(&state.kb);
    let kb_mode = state.config.kb_mode();
    let res = tokio::task::spawn_blocking(move || -> sovereign_types::Result<_> {
        Ok(KbStatusResponse {
            kb_mode,
            doc_count: kb.doc_count()?,
            chunk_count: kb.chunk_count()?,
            vector_count: kb.vector_count()?,
            requires_review_count: kb.requires_review_count()?,
        })
    })
    .await;
    match res {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(err)) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("kb status task failed: {err}"),
        ),
    }
}

async fn get_kb_search(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<SearchQuery>,
) -> Response {
    let trimmed = query.q.trim().to_owned();
    if trimmed.is_empty() {
        return Json(serde_json::json!({ "hits": [] })).into_response();
    }
    let limit = query.limit.unwrap_or(10).clamp(1, 100);
    let scope = query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let kb = state.kb.clone();
    let res = tokio::task::spawn_blocking(move || match scope.as_deref() {
        Some(sc) => kb.search_scoped_as(&caller, &trimmed, Some(sc), None, limit),
        None => kb.search_as(&caller, &trimmed, limit),
    })
    .await;
    match res {
        Ok(Ok(hits)) => Json(serde_json::json!({ "hits": hits })).into_response(),
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("search task failed: {err}"),
        ),
    }
}

async fn post_kb_ingest(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<IngestBody>,
) -> Response {
    if !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: kb ingest is workstation-admin only until per-scope ingest ships",
        );
    }
    let raw_path = body.path.trim().trim_matches(['"', '\'']).to_owned();
    if raw_path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "ingest path must not be empty");
    }

    let mut allowed_roots = vec![state.config.workspace_root.clone()];
    allowed_roots.extend(state.config.ingest_roots.iter().cloned());
    let deny_roots = state.tool_deps.deny_roots.clone();
    let path_for_check = raw_path.clone();
    let confined = tokio::task::spawn_blocking(move || {
        resolve_confined_existing_path(&allowed_roots, &deny_roots, &path_for_check)
    })
    .await;

    let target = match confined {
        Ok(Ok(p)) => p,
        Ok(Err(SovereignError::PolicyDenied(msg))) => {
            return api_error(StatusCode::FORBIDDEN, msg);
        }
        Ok(Err(SovereignError::InvalidInput(msg))) => {
            return api_error(StatusCode::BAD_REQUEST, msg);
        }
        Ok(Err(err)) => {
            return api_error(StatusCode::FORBIDDEN, err.to_string());
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("ingest path check failed: {err}"),
            );
        }
    };

    let Ok(_ingest_permit) = state.ingest_semaphore.clone().try_acquire_owned() else {
        return api_error(
            StatusCode::CONFLICT,
            "ingest_busy: another KB ingest is already in progress",
        );
    };

    let ingest_id = uuid::Uuid::new_v4().to_string();
    if let Err(err) = append_ingest_audit(
        state.audit.clone(),
        serde_json::json!({
            "kind": "kb_ingest_started",
            "ingest_id": ingest_id.clone(),
            "path": raw_path.clone(),
        }),
    )
    .await
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to record KB ingest intent: {err}"),
        );
    }

    let pipeline = state.pipeline.clone();
    let kb = state.kb.clone();
    let handle = tokio::runtime::Handle::current();

    let ingest_res = tokio::task::spawn_blocking(move || {
        handle.block_on(pipeline.ingest_path(&target, kb.as_ref()))
    })
    .await;

    match ingest_res {
        Ok(Ok(report)) => {
            if let Err(err) = append_ingest_audit(
                state.audit.clone(),
                serde_json::json!({
                    "kind": "kb_ingest",
                    "ingest_id": ingest_id.clone(),
                    "path": raw_path.clone(),
                    "ingested_docs": report.ingested_docs,
                    "requires_review_count": report.requires_review_count,
                    "failed_count": report.failed_files.len(),
                }),
            )
            .await
            {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("KB ingest completed but audit recording failed: {err}"),
                );
            }

            Json(IngestApiResponse {
                ok: true,
                ingested_docs: report.ingested_docs,
                requires_review_count: report.requires_review_count,
                failed_files: report.failed_files,
                warnings: report.warnings,
            })
            .into_response()
        }
        Ok(Err(err)) => {
            if let Err(audit_err) = append_ingest_audit(
                state.audit.clone(),
                serde_json::json!({
                    "kind": "kb_ingest_failed",
                    "ingest_id": ingest_id,
                    "error": err.to_string(),
                }),
            )
            .await
            {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("KB ingest failed ({err}); audit recording failed: {audit_err}"),
                );
            }
            let status = match err {
                sovereign_types::SovereignError::InvalidInput(_) => StatusCode::BAD_REQUEST,
                sovereign_types::SovereignError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::UNPROCESSABLE_ENTITY,
            };
            api_error(status, err.to_string())
        }
        Err(err) => {
            if let Err(audit_err) = append_ingest_audit(
                state.audit.clone(),
                serde_json::json!({
                    "kind": "kb_ingest_failed",
                    "ingest_id": ingest_id,
                    "error": err.to_string(),
                }),
            )
            .await
            {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("ingest task failed ({err}); audit recording failed: {audit_err}"),
                );
            }
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("ingest task join error: {err}"),
            )
        }
    }
}

pub(crate) async fn append_ingest_audit(
    audit: Arc<AuditStore>,
    event: serde_json::Value,
) -> std::result::Result<(), String> {
    tokio::task::spawn_blocking(move || audit.append(event))
        .await
        .map_err(|e| e.to_string())?
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn get_audit(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<AuditQuery>,
) -> Response {
    if !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    const DEFAULT_AUDIT_LIMIT: usize = 500;
    const MAX_AUDIT_LIMIT: usize = 5000;
    let since = query.since.unwrap_or(0);
    let limit = query.limit.unwrap_or(DEFAULT_AUDIT_LIMIT).clamp(1, MAX_AUDIT_LIMIT);
    let audit = state.audit.clone();
    match tokio::task::spawn_blocking(move || audit.events_tail(since, limit)).await {
        Ok(Ok(events)) => Json(serde_json::json!({ "events": events })).into_response(),
        Ok(Err(err)) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("audit read failed: {err}"),
        ),
    }
}

async fn get_audit_verify(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<AuditVerifyQuery>,
) -> Response {
    if !caller.is_admin() {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    let full = query.full.unwrap_or(false);
    let audit = state.audit.clone();
    match tokio::task::spawn_blocking(move || {
        if full {
            audit.verify()
        } else {
            audit.verify_incremental()
        }
    })
    .await
    {
        Ok(res) => Json(res).into_response(),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("audit verify failed: {err}"),
        ),
    }
}

async fn get_netmon(State(state): State<AppState>) -> Response {
    match state.netmon_snapshot.read() {
        Ok(snap) => Json(snap.clone()).into_response(),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "netmon lock poisoned"),
    }
}

#[derive(Debug, Deserialize)]
struct ChatHistoryEntry {
    role: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatRequestBody {
    #[serde(default)]
    bot: Option<String>,
    message: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    enable_thinking: bool,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    history: Vec<ChatHistoryEntry>,
    #[serde(default)]
    temporary: bool,
}

#[derive(Debug, Deserialize)]
struct ApprovalDecisionBody {
    allow: bool,
    #[serde(default)]
    edits: Option<serde_json::Value>,
    #[serde(default)]
    exclude_ops: Vec<u32>,
}

struct CancelOnDrop(CancelSignal);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn single_error_sse(code: &str, message: &str) -> Response {
    let payload = serde_json::json!({
        "code": code,
        "message": message,
    });
    let ev = Event::default().event("error").data(payload.to_string());
    let s = futures_util::StreamExt::boxed(stream::iter(vec![Ok::<_, Infallible>(ev)]));
    Sse::new(s).keep_alive(KeepAlive::default()).into_response()
}

/// CW-11: `tool_call` SSE carries argument keys but never raw values. Tool arguments
/// echo caller/LLM terms (queries, file content) that may contain restricted probe
/// tokens, so values are masked while the `{id, name, arguments}` shape stays intact.
/// Same-caller approval review still receives full args via `approval_required`.
pub fn mask_tool_arguments(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(mask_tool_arguments).collect())
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), mask_tool_arguments(v)))
                .collect(),
        ),
        _ => serde_json::Value::String("[REDACTED]".to_owned()),
    }
}

fn agent_event_to_sse(ev: AgentEvent) -> Event {
    match ev {
        AgentEvent::Thinking { delta } => Event::default()
            .event("thinking")
            .data(serde_json::json!({ "delta": delta }).to_string()),
        AgentEvent::Token { delta } => Event::default()
            .event("token")
            .data(serde_json::json!({ "delta": delta }).to_string()),
        AgentEvent::ToolCall(tc) => Event::default().event("tool_call").data(
            serde_json::json!({
                "id": tc.id,
                "name": tc.name,
                "arguments": mask_tool_arguments(&tc.arguments),
            })
            .to_string(),
        ),
        AgentEvent::ToolResult {
            id,
            name,
            ok,
            output,
        } => Event::default().event("tool_result").data(
            serde_json::json!({ "id": id, "name": name, "ok": ok, "output": output }).to_string(),
        ),
        AgentEvent::ApprovalRequired(req) => Event::default()
            .event("approval_required")
            .data(serde_json::to_string(&req).unwrap_or_else(|_| "{}".to_owned())),
        AgentEvent::Artifact(art) => Event::default()
            .event("artifact")
            .data(serde_json::to_string(&art).unwrap_or_else(|_| "{}".to_owned())),
        AgentEvent::Done {
            summary,
            model_used,
            audit_seq,
        } => Event::default().event("done").data(
            serde_json::json!({
                "summary": summary,
                "model_used": model_used,
                "audit_seq": audit_seq,
            })
            .to_string(),
        ),
        AgentEvent::Error { code, message } => Event::default().event("error").data(
            serde_json::json!({
                "code": code,
                "message": message,
            })
            .to_string(),
        ),
    }
}

async fn post_chat(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<ChatRequestBody>,
) -> Response {
    // CW-11: kb_search + company tools filter by this caller, so non-admin
    // callers may run agents within their own access scope.
    let agent_caller = crate::services::agent_caller_from_caller(&caller);
    let message = body.message.trim().to_owned();
    if message.is_empty() {
        return single_error_sse("invalid_input", "chat message must not be empty");
    }

    let bot_id = body
        .bot
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("lead");

    let persona = if let Some(found) = state.personas.iter().find(|p| p.id == bot_id) {
        found.clone()
    } else if bot_id == "lead" && state.personas.is_empty() {
        AgentPersona::default()
    } else {
        return single_error_sse("unknown_bot", &format!("unknown bot persona '{bot_id}'"));
    };

    let Some(llm) = state.agent_llm.clone() else {
        return single_error_sse(
            "unavailable",
            "Local LLM runtime is not configured in sovereign.toml",
        );
    };

    let mut run_cfg = AgentRunConfig::new(persona, message.clone());
    let request_attachments = body.attachments.clone();
    run_cfg.attachments = body.attachments;
    run_cfg.approval_timeout = state.approval_timeout;
    run_cfg.context_size = state.config.runtime_context_size as usize;
    run_cfg.context_token_budget = run_cfg
        .context_size
        .saturating_sub(run_cfg.max_response_tokens as usize)
        .max(1024);
    run_cfg.model_id = body
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    run_cfg.enable_thinking = body.enable_thinking;
    run_cfg.caller = Some(agent_caller);

    let client_history: Vec<sovereign_types::ChatMessage> = body
        .history
        .into_iter()
        .filter_map(|h| {
            let trimmed = h.content.trim();
            if trimmed.is_empty() {
                return None;
            }
            let role = match h.role.trim().to_ascii_lowercase().as_str() {
                "user" => sovereign_types::ChatRole::User,
                "assistant" => sovereign_types::ChatRole::Assistant,
                _ => return None,
            };
            Some(sovereign_types::ChatMessage::new(role, trimmed))
        })
        .rev()
        .take(16)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let temporary = body.temporary;
    let session_id_opt = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if !temporary {
        if let Some(ref sid) = session_id_opt {
            match state.chat_sessions.load_for_caller(
                sid,
                &caller.user_id,
                caller.is_admin(),
                bot_id,
            ) {
                Ok(stored) => {
                    run_cfg.history = if stored.is_empty() {
                        client_history.clone()
                    } else {
                        stored
                    };
                }
                Err(()) => {
                    return api_error(
                        StatusCode::FORBIDDEN,
                        "forbidden: chat session belongs to another user",
                    );
                }
            }
        } else {
            run_cfg.history = client_history.clone();
        }
    } else {
        run_cfg.history = client_history.clone();
    }

    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancelSignal::new();
    let cancel_guard = CancelOnDrop(cancel.clone());

    // Server-authoritative session id, returned via `x-chat-session-id` so the
    // client can keep talking to the same persisted timeline.
    let sid_final = session_id_opt.unwrap_or_else(new_session_id);
    let sid_header = sid_final.clone();

    if temporary {
        tokio::spawn(run_agent_loop(
            run_cfg,
            llm,
            Arc::clone(&state.tool_deps),
            Arc::clone(&state.approvals),
            state.audit.clone(),
            event_tx,
            cancel,
        ));
    } else {
        let (inner_tx, mut inner_rx) = tokio::sync::mpsc::unbounded_channel();
        let chat_sessions = Arc::clone(&state.chat_sessions);
        let owner_uid = caller.user_id.clone();
        let bot_owned = bot_id.to_owned();
        let user_msg = message;
        let user_attachments = request_attachments;
        let seed = run_cfg.history.clone();
        let sid_persist = sid_final.clone();
        tokio::spawn(run_agent_loop(
            run_cfg,
            llm,
            Arc::clone(&state.tool_deps),
            Arc::clone(&state.approvals),
            state.audit.clone(),
            inner_tx,
            cancel,
        ));
        tokio::spawn(async move {
            let mut streamed_text = String::new();
            let mut thinking_text = String::new();
            let mut tool_calls: Vec<PersistedToolCall> = Vec::new();
            let mut artifacts: Vec<sovereign_types::Artifact> = Vec::new();
            while let Some(ev) = inner_rx.recv().await {
                match &ev {
                    AgentEvent::Thinking { delta } => thinking_text.push_str(delta),
                    AgentEvent::Token { delta } => streamed_text.push_str(delta),
                    AgentEvent::ToolCall(tc) => tool_calls.push(PersistedToolCall {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        arguments: mask_tool_arguments(&tc.arguments),
                    }),
                    AgentEvent::Artifact(art) => artifacts.push(art.clone()),
                    AgentEvent::Done {
                        summary,
                        model_used,
                        audit_seq,
                    } => {
                        let assistant_final = if summary.trim().is_empty() {
                            streamed_text.trim()
                        } else {
                            summary.trim()
                        };
                        let thinking = {
                            let t = thinking_text.trim();
                            if t.is_empty() {
                                None
                            } else {
                                Some(t.to_owned())
                            }
                        };
                        chat_sessions.record_user_and_assistant(
                            RecordedUserTurn {
                                session_id: &sid_persist,
                                owner_user_id: &owner_uid,
                                bot_id: &bot_owned,
                                seed_history: &seed,
                                user_text: &user_msg,
                                attachments: &user_attachments,
                            },
                            RecordedAssistant {
                                sender: "bot".to_owned(),
                                text: assistant_final.to_owned(),
                                history_text: assistant_final.to_owned(),
                                for_history: !assistant_final.trim().is_empty(),
                                thinking,
                                tool_calls: std::mem::take(&mut tool_calls),
                                artifacts: std::mem::take(&mut artifacts),
                                meta: Some(serde_json::json!({
                                    "model_used": model_used,
                                    "audit_seq": audit_seq,
                                })),
                            },
                        );
                    }
                    AgentEvent::Error { code, message } => {
                        chat_sessions.record_user_and_assistant(
                            RecordedUserTurn {
                                session_id: &sid_persist,
                                owner_user_id: &owner_uid,
                                bot_id: &bot_owned,
                                seed_history: &seed,
                                user_text: &user_msg,
                                attachments: &user_attachments,
                            },
                            RecordedAssistant {
                                sender: "error".to_owned(),
                                text: message.clone(),
                                history_text: String::new(),
                                for_history: false,
                                thinking: None,
                                tool_calls: Vec::new(),
                                artifacts: Vec::new(),
                                meta: Some(serde_json::json!({ "code": code })),
                            },
                        );
                    }
                    _ => {}
                }
                if event_tx.send(ev).is_err() {
                    break;
                }
            }
        });
    }

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(
        (event_rx, Some(cancel_guard)),
        |(mut rx, guard)| async move {
            match rx.recv().await {
                Some(ev) => Some((Ok::<_, Infallible>(agent_event_to_sse(ev)), (rx, guard))),
                None => {
                    drop(guard);
                    None
                }
            }
        },
    ));
    let mut response = Sse::new(sse_stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    if let Ok(header_value) = HeaderValue::from_str(&sid_header) {
        response
            .headers_mut()
            .insert("x-chat-session-id", header_value);
    }
    response
}

#[derive(Debug, Deserialize, Default)]
struct ChatSessionsQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    archived: Option<String>,
}

fn parse_session_archived(raw: Option<&str>) -> Result<Option<bool>, String> {
    let normalized = raw.map(str::trim).unwrap_or("").to_ascii_lowercase();
    match normalized.as_str() {
        "" | "false" => Ok(Some(false)),
        "true" => Ok(Some(true)),
        "all" => Ok(None),
        other => Err(format!(
            "invalid archived filter '{other}' (expected true, false, or all)"
        )),
    }
}

async fn get_chat_sessions(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ChatSessionsQuery>,
) -> Response {
    let archived = match parse_session_archived(query.archived.as_deref()) {
        Ok(a) => a,
        Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
    };
    let sessions = state.chat_sessions.list_for_caller(
        &caller.user_id,
        caller.is_admin(),
        query.q.as_deref(),
        archived,
    );
    let persisted = state.chat_sessions.is_persistent();
    Json(serde_json::json!({ "sessions": sessions, "persisted": persisted })).into_response()
}

async fn get_chat_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state
        .chat_sessions
        .get_for_caller(&id, &caller.user_id, caller.is_admin())
    {
        Some(detail) => Json(serde_json::json!({ "session": detail })).into_response(),
        None => api_error(
            StatusCode::NOT_FOUND,
            format!("not_found: chat session '{id}' not found"),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
struct PatchChatSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    truncate_to_count: Option<usize>,
}

async fn patch_chat_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchChatSessionBody>,
) -> Response {
    match state
        .chat_sessions
        .patch_session(&id, &caller.user_id, caller.is_admin(), &body)
    {
        Ok(Some(detail)) => Json(serde_json::json!({ "session": detail })).into_response(),
        Ok(None) => api_error(
            StatusCode::NOT_FOUND,
            format!("not_found: chat session '{id}' not found"),
        ),
        Err(msg) => api_error(StatusCode::BAD_REQUEST, format!("invalid_input: {msg}")),
    }
}

async fn delete_chat_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if state
        .chat_sessions
        .delete_session(&id, &caller.user_id, caller.is_admin())
    {
        Json(serde_json::json!({ "deleted": true, "id": id })).into_response()
    } else {
        api_error(
            StatusCode::NOT_FOUND,
            format!("not_found: chat session '{id}' not found"),
        )
    }
}

async fn get_approvals(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Json<serde_json::Value> {
    // Admins see every pending approval; other callers see only their own.
    let pending = if caller.is_admin() {
        state.approvals.list_pending()
    } else {
        state.approvals.list_pending_for_user(&caller.user_id)
    };
    Json(serde_json::json!({ "pending": pending }))
}

pub(crate) fn is_strict_approval_request(req: &sovereign_types::ApprovalRequest) -> bool {
    req.tool == "email_send"
        || req.args.get("tier").and_then(|v| v.as_str()) == Some("strict")
        || req.args.pointer("/preview/kind").and_then(|v| v.as_str()) == Some("email")
}

async fn post_approval(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Response {
    // Atomic owner + payload snapshot: strict approvals (including `email_send`)
    // stay strictly owner-only with no admin bypass (matching `post_inbox_resolve`).
    let Some((owner, req_opt)) = state.approvals.pending_snapshot(&id) else {
        return api_error(StatusCode::NOT_FOUND, format!("approval_not_found: {id}"));
    };
    let is_strict = req_opt.as_ref().is_some_and(is_strict_approval_request);
    match owner.as_deref() {
        // Legacy unowned approvals stay admin-only (fail closed).
        None if !caller.is_admin() => {
            return api_error(StatusCode::FORBIDDEN, "forbidden: approval is admin-only");
        }
        Some(owner_id) if is_strict && owner_id != caller.user_id => {
            return api_error(
                StatusCode::FORBIDDEN,
                format!("forbidden: strict approval '{id}' may only be resolved by its owner"),
            );
        }
        Some(owner_id) if owner_id != caller.user_id && !caller.is_admin() => {
            return api_error(
                StatusCode::FORBIDDEN,
                format!("forbidden: approval '{id}' belongs to another user"),
            );
        }
        _ => {}
    }
    if let Some(ref ring) = state.ring {
        if is_strict && body.allow {
            // Mirror `ring_api.rs::post_inbox_resolve`: verify the owner's
            // server-derived From address still resolves before releasing send.
            let sender_user = owner.as_deref().unwrap_or(&caller.user_id);
            if let Err(e) = ring.store.derive_from_address(
                sender_user,
                None,
                &state.config.ring.mail.from_address,
            ) {
                let status = match e.code {
                    "policy_denied" | "pin_violation" | "mail_policy" => StatusCode::FORBIDDEN,
                    "invalid_input" => StatusCode::BAD_REQUEST,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                return api_error(status, format!("{}: {}", e.code, e.message));
            }
        }
        let is_ring_approval = req_opt.as_ref().is_some_and(|req| {
            req.args
                .get("ring")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        });
        if is_ring_approval {
            let edits = match parse_approval_edits(body.edits.clone()) {
                Ok(edits) => edits,
                Err(err) => return api_error(StatusCode::BAD_REQUEST, err),
            };
            let exclude_ops = body.exclude_ops.into_iter().map(|i| i as usize).collect();
            ring.set_decision_extras(&id, DecisionExtras { edits, exclude_ops });
        }
    }

    match state.approvals.resolve(&id, body.allow) {
        Ok(true) => Json(serde_json::json!({
            "ok": true,
            "id": id,
            "decision": if body.allow { "allowed" } else { "denied" },
        }))
        .into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("approval_not_found: {id}")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_artifacts(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let artifacts = Arc::clone(&state.artifacts);
    let user_id = caller.user_id.clone();
    let is_admin = caller.is_admin();
    match tokio::task::spawn_blocking(move || {
        let mut list = artifacts.list_for_caller(&user_id, is_admin);
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    })
    .await
    {
        Ok(list) => Json(serde_json::json!({ "artifacts": list })).into_response(),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("artifact list task failed: {err}"),
        ),
    }
}

async fn get_artifact(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let artifacts = Arc::clone(&state.artifacts);
    let id_clone = id.clone();
    let user_id = caller.user_id.clone();
    let is_admin = caller.is_admin();
    match tokio::task::spawn_blocking(move || {
        artifacts.get_bytes_for_caller(&id_clone, &user_id, is_admin)
    })
    .await
    {
        Ok(Ok(Some(loaded))) => {
            let raw_name = Path::new(&loaded.metadata.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("artifact.bin");
            let safe_name: String = raw_name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            let filename = if safe_name.is_empty() {
                "artifact.bin".to_owned()
            } else {
                safe_name
            };
            let content_type = content_type_for_kind(&loaded.metadata.kind);
            let disp = format!("attachment; filename=\"{filename}\"");
            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, content_type)
                .header(CONTENT_DISPOSITION, disp)
                .body(Body::from(loaded.bytes))
                .unwrap_or_else(|e| {
                    api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("artifact response build failed: {e}"),
                    )
                })
        }
        Ok(Ok(None)) => api_error(StatusCode::NOT_FOUND, format!("artifact_not_found: {id}")),
        Ok(Err(err)) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("artifact read join failed: {err}"),
        ),
    }
}

async fn api_not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "not_found: api endpoint not found")
}

async fn missing_gui_fallback() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        "MAOS Sovereign web-gui/dist not built yet. Run npm run build in web-gui/.",
    )
        .into_response()
}

pub(crate) fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ErrorBody { error: msg.into() })).into_response()
}

pub(crate) fn parse_approval_edits(
    edits: Option<serde_json::Value>,
) -> std::result::Result<Option<EmailEdits>, String> {
    edits
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| format!("invalid_edits: {e}"))
}

fn format_daemon_url(host: &str, port: u16, token: &str, include_token: bool) -> String {
    if include_token {
        format!("http://{host}:{port}/?token={token}")
    } else {
        format!("http://{host}:{port}/")
    }
}

/// Format a deterministic summary of ingestion results for CLI output and `e2e.ps1`.
pub fn format_ingest_summary(
    ingested_docs: usize,
    requires_review_count: usize,
    failed_files: &[FailedFile],
) -> String {
    let mut lines = vec![format!(
        "Ingested {ingested_docs} document(s) (requires_review={requires_review_count}), failed {} file(s)",
        failed_files.len()
    )];
    for failed in failed_files {
        lines.push(format!(
            "  FAILED {}: {}",
            Path::new(&failed.path).display(),
            failed.reason
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod cw04_auth_tests {
    use super::*;
    use sovereign_kb::vault::NewUser;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn daemon_token_maps_to_workstation_admin_and_users_resolve() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cw04_auth_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let users = UserStore::open(dir.join("ring.sqlite")).unwrap();
        let admin =
            resolve_caller_from_token(&users, "daemon-token", "daemon-token").expect("daemon");
        assert!(admin.is_admin());
        assert!(resolve_caller_from_token(&users, "daemon-token", "bogus").is_none());
        users
            .add_user(
                &NewUser::new(
                    "usr_ops",
                    "Ops",
                    vec!["ops".to_owned()],
                    vec!["internal".to_owned()],
                    "user-token-1",
                )
                .unwrap(),
            )
            .unwrap();
        let caller =
            resolve_caller_from_token(&users, "daemon-token", "user-token-1").expect("user");
        assert_eq!(caller.user_id, "usr_ops");
        assert!(!caller.is_admin());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod bind_address_tests {
    use super::*;

    #[test]
    fn configured_localhost_binds_to_loopback_and_rejects_lan_addresses() {
        assert_eq!(
            configured_bind_addr("localhost", 7341).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 7341))
        );
        assert_eq!(
            configured_bind_addr("::1", 7341).unwrap(),
            SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 7341))
        );
        assert!(configured_bind_addr("0.0.0.0", 7341).is_err());
    }

    #[test]
    fn address_in_use_reports_existing_daemon_without_ephemeral_fallback() {
        let err = daemon_bind_error(
            SocketAddr::from(([127, 0, 0, 1], 7341)),
            std::io::Error::new(std::io::ErrorKind::AddrInUse, "occupied"),
        );
        assert!(err.to_string().contains("daemon is already running"));
    }

    #[test]
    fn malformed_approval_edits_are_rejected() {
        let err = parse_approval_edits(Some(serde_json::json!({ "subject": 42 }))).unwrap_err();
        assert!(err.starts_with("invalid_edits:"));
    }

    #[test]
    fn startup_url_omits_token_when_output_is_not_a_terminal() {
        assert_eq!(
            format_daemon_url("127.0.0.1", 7341, "secret", false),
            "http://127.0.0.1:7341/"
        );
        assert!(format_daemon_url("127.0.0.1", 7341, "secret", true).contains("?token=secret"));
    }
}

#[cfg(test)]
mod w2_netmon_wiring_tests {
    use super::*;
    use sovereign_netmon::{classify_remote, RemoteKind};

    fn mail_cfg() -> RingMailConfig {
        RingMailConfig {
            enabled: true,
            smtp_host: "192.168.1.50".to_owned(),
            smtp_port: 587,
            smtp_tls: "starttls".to_owned(),
            smtp_username: String::new(),
            from_address: "daemon@maos.local".to_owned(),
            allowed_recipient_domains: vec!["maos.local".to_owned()],
            allowed_host_cidrs: vec![IpCidr::parse("192.168.1.0/24").unwrap()],
            ca_cert_path: None,
            relay_enabled: true,
            peers: vec![
                crate::config::RingMailPeerConfig {
                    peer_id: "peer1".to_owned(),
                    name: "Branch".to_owned(),
                    base_url: "https://10.0.0.9:8443".to_owned(),
                    cidr: IpCidr::parse("10.0.0.0/24").unwrap(),
                    ca_cert_path: None,
                    tls_fingerprint: None,
                    domain: "branch.local".to_owned(),
                    enabled: true,
                },
                crate::config::RingMailPeerConfig {
                    peer_id: "peer2".to_owned(),
                    name: "Disabled".to_owned(),
                    base_url: "https://10.0.1.9:8443".to_owned(),
                    cidr: IpCidr::parse("10.0.1.0/24").unwrap(),
                    ca_cert_path: None,
                    tls_fingerprint: None,
                    domain: "disabled.local".to_owned(),
                    enabled: false,
                },
            ],
            local_domains: vec!["maos.local".to_owned()],
            max_recipients: 10,
            max_attachments: 0,
            max_attachment_mb: 0,
            send_delay_secs: 0,
            reader: "local".to_owned(),
            mailpit_api: String::new(),
            demo_server: None,
        }
    }

    #[test]
    fn w2_lan_mail_targets_cover_allowed_cidrs_and_peers() {
        let cfg = mail_cfg();
        let targets = lan_mail_targets(&cfg);
        assert_eq!(
            classify_remote("192.168.1.5".parse().unwrap(), 587, &targets),
            RemoteKind::LanScoped
        );
        assert_eq!(
            classify_remote("10.0.0.5".parse().unwrap(), 8443, &targets),
            RemoteKind::LanScoped
        );
        assert_eq!(
            classify_remote("192.168.1.5".parse().unwrap(), 25, &targets),
            RemoteKind::External
        );
        assert_eq!(
            classify_remote("8.8.8.8".parse().unwrap(), 587, &targets),
            RemoteKind::External
        );
        assert_eq!(
            classify_remote("127.0.0.1".parse().unwrap(), 587, &targets),
            RemoteKind::Loopback
        );
        // Disabled peer contributes no target.
        assert_eq!(
            classify_remote("10.0.1.5".parse().unwrap(), 8443, &targets),
            RemoteKind::External
        );
    }

    #[test]
    fn w2_relay_peer_source_allowed_gate() {
        let mut cfg = mail_cfg();
        assert!(relay_peer_source_allowed(
            &cfg,
            Some("10.0.0.9".parse().unwrap())
        ));
        assert!(!relay_peer_source_allowed(
            &cfg,
            Some("192.168.1.9".parse().unwrap())
        ));
        assert!(!relay_peer_source_allowed(
            &cfg,
            Some("10.0.1.9".parse().unwrap())
        ));
        assert!(!relay_peer_source_allowed(&cfg, None));
        cfg.relay_enabled = false;
        assert!(!relay_peer_source_allowed(
            &cfg,
            Some("10.0.0.9".parse().unwrap())
        ));
    }
}
