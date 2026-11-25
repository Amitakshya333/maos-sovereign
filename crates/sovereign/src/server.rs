use crate::audit::AuditStore;
use crate::bots::BotPublic;
use crate::config::SovereignConfig;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sovereign_ingest::{FailedFile, IngestPipeline, IngestWarning};
use sovereign_kb::SqliteKbStore;
use sovereign_llm::{query_vram_nvidia_smi, GpuCoordinator};
use sovereign_netmon::SovereignNetMonitor;
use sovereign_types::{KbStore, ModelRole, NetMonitor, NetStatus, SocketObservation};
use std::convert::Infallible;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<SovereignConfig>,
    pub token: String,
    pub lan_mode: bool,
    pub expected_port: u16,
    pub kb: Arc<SqliteKbStore>,
    pub pipeline: Arc<IngestPipeline>,
    pub audit: Arc<AuditStore>,
    pub bots: Arc<Vec<BotPublic>>,
    pub gpu: Option<Arc<GpuCoordinator>>,
    pub netmon_snapshot: Arc<RwLock<NetmonSnapshot>>,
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

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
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
        std::fs::write(&path, format!("{token}\n")).map_err(|e| {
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
    pub pipeline: Arc<IngestPipeline>,
    pub audit: Arc<AuditStore>,
    pub bots: Vec<BotPublic>,
    pub gpu: Option<Arc<GpuCoordinator>>,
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
    AppState {
        config: Arc::new(config),
        token,
        lan_mode,
        expected_port,
        kb: services.kb,
        pipeline: services.pipeline,
        audit: services.audit,
        bots: Arc::new(services.bots),
        gpu: services.gpu,
        netmon_snapshot: Arc::new(RwLock::new(NetmonSnapshot {
            root_pid,
            net_status: initial_net,
            observations,
        })),
    }
}

pub fn build_router(state: AppState) -> Router {
    let web_dist = state.config.web_gui_dist.clone();
    let api_protected = Router::new()
        .route("/status", get(get_status))
        .route("/bots", get(get_bots))
        .route("/kb/search", get(get_kb_search))
        .route("/kb/ingest", post(post_kb_ingest))
        .route("/audit", get(get_audit))
        .route("/audit/verify", get(get_audit_verify))
        .route("/netmon", get(get_netmon))
        .route("/chat", post(post_chat))
        .route("/approvals/{id}", post(post_approval))
        .route("/artifacts/{id}", get(get_artifact))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let mut router = Router::new()
        .route("/api/health", get(get_health))
        .route("/health", get(get_health))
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

pub async fn run_daemon(
    config: SovereignConfig,
    lan_mode: bool,
    port_override: Option<u16>,
    services: AppServices,
) -> sovereign_types::Result<()> {
    let port = port_override.unwrap_or(config.port);
    let bind_ip = if lan_mode {
        "0.0.0.0"
    } else {
        config.bind_host.as_str()
    };
    let addr: SocketAddr = format!("{bind_ip}:{port}").parse().map_err(|e| {
        sovereign_types::SovereignError::InvalidInput(format!(
            "invalid bind address '{bind_ip}:{port}': {e}"
        ))
    })?;

    let listener = TcpListener::bind(addr).await.map_err(|e| {
        sovereign_types::SovereignError::Io(format!("failed binding daemon on {addr}: {e}"))
    })?;
    let actual_addr = listener.local_addr().map_err(|e| {
        sovereign_types::SovereignError::Io(format!("failed reading local bind addr: {e}"))
    })?;

    let token = generate_session_token();
    let _token_guard = TokenFileGuard::write_new(config.token_path(), &token)?;

    let _ = services.audit.append(serde_json::json!({
        "kind": "daemon_started",
        "mode": if lan_mode { "lan" } else { "loopback" },
        "bind": actual_addr.to_string(),
        "kb_mode": config.kb_mode(),
    }))?;

    let state = build_app_state(
        config,
        token.clone(),
        lan_mode,
        actual_addr.port(),
        services,
    );

    let net_state = state.netmon_snapshot.clone();
    let netmon_task = tokio::spawn(async move {
        let monitor = SovereignNetMonitor::new();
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
    });

    let display_host = if lan_mode {
        "127.0.0.1".to_owned()
    } else {
        actual_addr.ip().to_string()
    };
    println!(
        "MAOS Sovereign daemon listening on http://{display_host}:{}/?token={token}",
        actual_addr.port()
    );
    let _ = std::io::stdout().flush();

    let shutdown_gpu = state.gpu.clone();
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| {
            sovereign_types::SovereignError::Internal(format!("daemon serve error: {e}"))
        })?;

    netmon_task.abort();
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
        NetStatus::Violation(list) => list.clone(),
        NetStatus::Clean | NetStatus::MonitorError(_) => Vec::new(),
    }
}

async fn enforce_host_and_origin(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if !state.lan_mode {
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

async fn require_auth(State(state): State<AppState>, req: Request<Body>, next: Next) -> Response {
    let provided = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    let authorized =
        provided.is_some_and(|tok| constant_time_eq(tok.as_bytes(), state.token.as_bytes()));
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ErrorBody {
                error: "unauthorized".to_owned(),
            }),
        )
            .into_response();
    }

    next.run(req).await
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
    })
}

async fn get_status(State(state): State<AppState>) -> Json<StatusResponse> {
    let audit = state.audit.clone();
    let (audit_res, vram) = tokio::join!(
        tokio::task::spawn_blocking(move || audit.verify().ok),
        query_vram_nvidia_smi()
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

async fn get_kb_search(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Response {
    let trimmed = query.q.trim().to_owned();
    if trimmed.is_empty() {
        return Json(serde_json::json!({ "hits": [] })).into_response();
    }
    let limit = query.limit.unwrap_or(10).clamp(1, 100);
    let kb = state.kb.clone();
    let res = tokio::task::spawn_blocking(move || kb.search(&trimmed, limit)).await;
    match res {
        Ok(Ok(hits)) => Json(serde_json::json!({ "hits": hits })).into_response(),
        Ok(Err(err)) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("search task failed: {err}"),
        ),
    }
}

async fn post_kb_ingest(State(state): State<AppState>, Json(body): Json<IngestBody>) -> Response {
    let raw_path = body.path.trim().trim_matches(['"', '\'']).to_owned();
    if raw_path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "ingest path must not be empty");
    }

    let target = PathBuf::from(&raw_path);
    let pipeline = state.pipeline.clone();
    let kb = state.kb.clone();
    let handle = tokio::runtime::Handle::current();

    let ingest_res = tokio::task::spawn_blocking(move || {
        handle.block_on(pipeline.ingest_path(&target, kb.as_ref()))
    })
    .await;

    match ingest_res {
        Ok(Ok(report)) => {
            let audit = state.audit.clone();
            let audit_payload = serde_json::json!({
                "kind": "kb_ingest",
                "path": raw_path,
                "ingested_docs": report.ingested_docs,
                "requires_review_count": report.requires_review_count,
                "failed_count": report.failed_files.len(),
            });
            let _ = tokio::task::spawn_blocking(move || audit.append(audit_payload)).await;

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
            let status = match err {
                sovereign_types::SovereignError::InvalidInput(_) => StatusCode::BAD_REQUEST,
                sovereign_types::SovereignError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::UNPROCESSABLE_ENTITY,
            };
            api_error(status, err.to_string())
        }
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("ingest task join error: {err}"),
        ),
    }
}

async fn get_audit(State(state): State<AppState>, Query(query): Query<AuditQuery>) -> Response {
    let since = query.since.unwrap_or(0);
    let audit = state.audit.clone();
    match tokio::task::spawn_blocking(move || audit.events_since(since)).await {
        Ok(Ok(events)) => Json(serde_json::json!({ "events": events })).into_response(),
        Ok(Err(err)) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("audit read failed: {err}"),
        ),
    }
}

async fn get_audit_verify(State(state): State<AppState>) -> Response {
    let audit = state.audit.clone();
    match tokio::task::spawn_blocking(move || audit.verify()).await {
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

async fn post_chat() -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>>
{
    let payload = serde_json::json!({
        "code": "unavailable",
        "message": "LLM runtime and agent loop (C2/C3) are not yet enabled in C4-skel"
    });
    let ev = Event::default().event("error").data(payload.to_string());
    let stream = stream::iter(vec![Ok(ev)]);
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn post_approval(AxumPath(id): AxumPath<String>) -> Response {
    api_error(StatusCode::NOT_FOUND, format!("approval_not_found: {id}"))
}

async fn get_artifact(AxumPath(id): AxumPath<String>) -> Response {
    api_error(StatusCode::NOT_FOUND, format!("artifact_not_found: {id}"))
}

async fn missing_gui_fallback() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        "MAOS Sovereign web-gui/dist not built yet. Run npm run build in web-gui/.",
    )
        .into_response()
}

fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ErrorBody { error: msg.into() })).into_response()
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
