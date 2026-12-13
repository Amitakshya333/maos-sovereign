use crate::server::{api_error, AppState};
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sovereign_agent::code_tools::list_code_entries;
use sovereign_agent::ring::now_utc_rfc3339;
use sovereign_agent::{
    effective_deny_roots, resolve_confined_dir_with_deny, run_code_turn, AgentAuditSink,
    CancelSignal, CodeEvent, CodeSessionState, CodeTurnCtx,
};
use sovereign_kb::vault::Caller;
use sovereign_llm::config::{
    DEFAULT_CODE_CONTEXT_WINDOW, MAX_CODE_CONTEXT_WINDOW, MIN_CODE_CONTEXT_WINDOW,
};
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{mpsc, Mutex as TokioMutex, Notify};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct WireCodeEvent {
    pub seq: u64,
    pub event: String,
    pub data: Value,
}

impl WireCodeEvent {
    fn to_sse(&self) -> Event {
        Event::default()
            .id(self.seq.to_string())
            .event(self.event.clone())
            .data(self.data.to_string())
    }
}

struct CodeSessionEntry {
    session_id: String,
    repo_root: PathBuf,
    owner_user_id: String,
    created_at: String,
    state: Arc<TokioMutex<CodeSessionState>>,
    active_turn: Arc<StdMutex<Option<CancelSignal>>>,
    events: Arc<StdMutex<Vec<WireCodeEvent>>>,
    notify: Arc<Notify>,
}

#[derive(Default)]
pub struct CodeSessionStore {
    sessions: StdMutex<HashMap<String, Arc<CodeSessionEntry>>>,
}

impl CodeSessionStore {
    fn insert(&self, entry: CodeSessionEntry) -> Arc<CodeSessionEntry> {
        let id = entry.session_id.clone();
        let arc = Arc::new(entry);
        if let Ok(mut guard) = self.sessions.lock() {
            guard.insert(id, Arc::clone(&arc));
        }
        arc
    }

    fn get(&self, session_id: &str) -> Option<Arc<CodeSessionEntry>> {
        self.sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
    }

    fn list_for_user(&self, owner_user_id: &str) -> Vec<Arc<CodeSessionEntry>> {
        let mut out: Vec<Arc<CodeSessionEntry>> = self
            .sessions
            .lock()
            .ok()
            .map(|g| {
                g.values()
                    .filter(|s| s.owner_user_id == owner_user_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        out
    }
}

struct ActiveTurnGuard {
    slot: Arc<StdMutex<Option<CancelSignal>>>,
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = None;
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/code/config", get(get_code_config))
        .route(
            "/code/sessions",
            get(get_code_sessions).post(post_code_session),
        )
        .route("/code/sessions/{id}/files", get(get_code_session_files))
        .route("/code/sessions/{id}/messages", post(post_code_message))
        .route("/code/sessions/{id}/events", get(get_code_events))
        .route("/code/sessions/{id}/cancel", post(post_code_cancel))
        .layer(middleware::from_fn(require_code_admin))
}

async fn require_code_admin(req: Request<Body>, next: Next) -> Response {
    let allowed = req
        .extensions()
        .get::<Caller>()
        .is_some_and(Caller::is_admin);
    if !allowed {
        return api_error(StatusCode::FORBIDDEN, "forbidden: admin required");
    }
    next.run(req).await
}

fn effective_code_context_window(state: &AppState) -> u32 {
    state
        .config
        .code
        .context_window
        .unwrap_or(DEFAULT_CODE_CONTEXT_WINDOW)
        .clamp(MIN_CODE_CONTEXT_WINDOW, MAX_CODE_CONTEXT_WINDOW)
}

fn display_clean_path(path: &std::path::Path) -> String {
    let raw = path.display().to_string();
    if let Some(unc_tail) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{unc_tail}")
    } else if let Some(drive_tail) = raw.strip_prefix(r"\\?\") {
        drive_tail.to_owned()
    } else {
        raw
    }
}

async fn get_code_config(State(state): State<AppState>) -> Response {
    let repo_root = state
        .config
        .code
        .repo_root
        .as_ref()
        .map(|p| display_clean_path(p))
        .or_else(|| {
            if state.config.code.enabled {
                Some(display_clean_path(&state.config.workspace_root))
            } else {
                None
            }
        });
    Json(json!({
        "enabled": state.config.code.enabled,
        "repo_root": repo_root,
        "context_window": effective_code_context_window(&state),
    }))
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct CreateCodeSessionBody {
    #[serde(default, alias = "repo_root")]
    workspace: Option<String>,
}

async fn post_code_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    if state.gpu.is_none() {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "llm_unavailable: Local LLM runtime is not configured in sovereign.toml",
        );
    }

    let body = if raw_body.iter().all(|b| b.is_ascii_whitespace()) {
        CreateCodeSessionBody::default()
    } else {
        match serde_json::from_slice::<CreateCodeSessionBody>(&raw_body) {
            Ok(b) => b,
            Err(err) => {
                return api_error(StatusCode::BAD_REQUEST, format!("invalid_json: {err}"));
            }
        }
    };

    let requested_root = body
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let ws_root = state.config.workspace_root.clone();
    let cfg_root = state.config.code.repo_root.clone();
    let deny_roots = state.tool_deps.deny_roots.clone();

    let resolved = tokio::task::spawn_blocking(move || {
        let candidate_raw = match requested_root {
            Some(req) => req,
            None => match cfg_root {
                Some(ref r) => r.to_string_lossy().into_owned(),
                None => ".".to_owned(),
            },
        };
        let resolved_dir = resolve_confined_dir_with_deny(&ws_root, &deny_roots, &candidate_raw)?;
        let effective_deny = effective_deny_roots(&resolved_dir, &deny_roots);
        resolve_confined_dir_with_deny(&resolved_dir, &effective_deny, ".")
    })
    .await;

    let repo_root = match resolved {
        Ok(Ok(dir)) => dir,
        Ok(Err(err)) => {
            let status = match err {
                sovereign_types::SovereignError::PolicyDenied(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_REQUEST,
            };
            return api_error(status, err.to_string());
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("repo_root resolution failed: {err}"),
            );
        }
    };

    let session_id = format!("cs_{}", Uuid::new_v4().simple());
    let created_at = now_utc_rfc3339();
    let repo_display = display_clean_path(&repo_root);
    state.code_sessions.insert(CodeSessionEntry {
        session_id: session_id.clone(),
        repo_root,
        owner_user_id: caller.user_id,
        created_at: created_at.clone(),
        state: Arc::new(TokioMutex::new(CodeSessionState::default())),
        active_turn: Arc::new(StdMutex::new(None)),
        events: Arc::new(StdMutex::new(Vec::new())),
        notify: Arc::new(Notify::new()),
    });

    Json(json!({
        "session_id": session_id,
        "repo_root": repo_display,
        "created_at": created_at,
    }))
    .into_response()
}

async fn get_code_sessions(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let sessions: Vec<Value> = state
        .code_sessions
        .list_for_user(&caller.user_id)
        .into_iter()
        .map(|s| {
            let active = s.active_turn.lock().map(|g| g.is_some()).unwrap_or(false);
            json!({
                "session_id": s.session_id,
                "repo_root": display_clean_path(&s.repo_root),
                "created_at": s.created_at,
                "active": active,
            })
        })
        .collect();
    Json(json!({ "sessions": sessions })).into_response()
}

#[derive(Debug, Deserialize)]
struct CodeFilesQuery {
    path: Option<String>,
    depth: Option<usize>,
}

async fn get_code_session_files(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CodeFilesQuery>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let repo_root = session.repo_root.clone();
    let base_deny = state.tool_deps.deny_roots.clone();
    let rel_dir = query.path.clone();
    let depth = query.depth.unwrap_or(3).clamp(1, 3);
    let listed = match tokio::task::spawn_blocking(move || {
        let deny = effective_deny_roots(&repo_root, &base_deny);
        list_code_entries(&repo_root, &deny, rel_dir.as_deref(), depth)
    })
    .await
    {
        Ok(Ok(l)) => l,
        Ok(Err(err)) => {
            let status = match err {
                sovereign_types::SovereignError::PolicyDenied(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_REQUEST,
            };
            return api_error(status, err.to_string());
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("code file listing failed: {err}"),
            );
        }
    };

    let files: Vec<String> = listed
        .entries
        .iter()
        .filter(|e| !e.ends_with('/'))
        .cloned()
        .collect();
    let count = files.len();
    Json(json!({
        "session_id": session.session_id,
        "repo_root": display_clean_path(&session.repo_root),
        "path": listed.path,
        "files": files,
        "entries": listed.entries,
        "count": count,
        "truncated": listed.truncated,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct CodeMessageBody {
    #[serde(alias = "message")]
    prompt: String,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    enable_thinking: bool,
}

async fn post_code_message(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<CodeMessageBody>,
) -> Response {
    if !state.config.code.enabled {
        return api_error(StatusCode::NOT_FOUND, "code_disabled: [code] is disabled");
    }
    let Some(llm) = state.gpu.clone() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "llm_unavailable: Local LLM runtime is not configured in sovereign.toml",
        );
    };
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let message = body.prompt.trim().to_owned();
    if message.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "code message must not be empty");
    }

    let requested_model_id = body
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref mid) = requested_model_id {
        if !llm.configured_models().iter().any(|m| m.id == *mid) {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("model_not_found: model '{mid}' is not configured in sovereign.toml"),
            );
        }
    }
    let enable_thinking = body.enable_thinking;

    let cancel = CancelSignal::new();
    {
        let Ok(mut active_guard) = session.active_turn.lock() else {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "active turn mutex poisoned",
            );
        };
        if active_guard.is_some() {
            return api_error(
                StatusCode::CONFLICT,
                "turn_active: a turn is already active on this session",
            );
        }
        *active_guard = Some(cancel.clone());
    }
    let active_guard = ActiveTurnGuard {
        slot: Arc::clone(&session.active_turn),
    };

    let turn_id = format!("ct_{}", Uuid::new_v4().simple());
    let (raw_tx, mut raw_rx) = mpsc::channel::<CodeEvent>(128);
    let (wire_tx, wire_rx) = mpsc::unbounded_channel::<WireCodeEvent>();
    let user_message_event = append_wire_event_data(
        &session,
        "code.user.message",
        json!({
            "turn_id": turn_id.clone(),
            "role": "user",
            "text": body.prompt,
        }),
    );
    let _ = wire_tx.send(user_message_event);

    let session_for_loop = Arc::clone(&session);
    let deny_roots = state.tool_deps.deny_roots.clone();
    let approvals = Arc::clone(&state.approvals);
    let audit = Arc::clone(&state.audit);
    let code_ctx_window = effective_code_context_window(&state) as usize;
    let approval_timeout = state.approval_timeout;
    let owner_user_id = Some(caller.user_id);
    let turn_id_for_loop = turn_id.clone();

    let session_for_fwd = Arc::clone(&session);
    let forwarder = tokio::spawn(async move {
        while let Some(ev) = raw_rx.recv().await {
            let wire = append_wire_event(&session_for_fwd, ev);
            let _ = wire_tx.send(wire);
        }
    });

    tokio::spawn(async move {
        let _active = active_guard;
        let mut session_state = session_for_loop.state.lock().await;
        session_state.model_id = requested_model_id;
        session_state.enable_thinking = enable_thinking;
        let res = run_code_turn(
            CodeTurnCtx {
                llm,
                repo_root: session_for_loop.repo_root.clone(),
                deny_roots,
                approvals,
                audit: audit.as_ref() as &dyn AgentAuditSink,
                cancel,
                tx: raw_tx.clone(),
                session_id: session_for_loop.session_id.clone(),
                turn_id: turn_id_for_loop.clone(),
                owner_user_id,
                code_context_window: code_ctx_window,
                approval_timeout,
                session: &mut session_state,
            },
            &message,
        )
        .await;
        if let Err(err) = res {
            // Ensure callers receive a terminal error if `run_code_turn` returned before emitting one.
            let already_errored = session_for_loop
                .events
                .lock()
                .ok()
                .and_then(|g| g.last().map(|e| e.event == "code.turn.completed"))
                .unwrap_or(false);
            if !already_errored {
                let _ = raw_tx
                    .send(CodeEvent::Error {
                        turn_id: Some(turn_id_for_loop.clone()),
                        code: "code_turn_error".to_owned(),
                        message: err.to_string(),
                    })
                    .await;
                let _ = raw_tx
                    .send(CodeEvent::TurnCompleted {
                        turn_id: turn_id_for_loop,
                        tool_calls: 0,
                        status: "error".to_owned(),
                        model: None,
                    })
                    .await;
            }
        }
        drop(raw_tx);
        let _ = forwarder.await;
    });

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(wire_rx, |mut rx| async move {
        rx.recv().await.map(|wire| (Ok::<_, Infallible>(wire.to_sse()), rx))
    }));
    Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

fn append_wire_event(session: &CodeSessionEntry, ev: CodeEvent) -> WireCodeEvent {
    let event_name = ev.event_name().to_owned();
    let data_map = match serde_json::to_value(&ev) {
        Ok(Value::Object(mut top)) => match top.remove("data") {
            Some(Value::Object(inner)) => inner,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    append_wire_event_data(session, &event_name, Value::Object(data_map))
}

fn append_wire_event_data(
    session: &CodeSessionEntry,
    event_name: &str,
    data: Value,
) -> WireCodeEvent {
    let mut data_map = data.as_object().cloned().unwrap_or_default();
    let wire = {
        let mut guard = session.events.lock().unwrap_or_else(|e| e.into_inner());
        let seq = (guard.len() as u64) + 1;
        data_map.insert("seq".to_owned(), json!(seq));
        data_map.insert("session_id".to_owned(), json!(session.session_id));
        let wire = WireCodeEvent {
            seq,
            event: event_name.to_owned(),
            data: Value::Object(data_map),
        };
        guard.push(wire.clone());
        wire
    };
    session.notify.notify_waiters();
    wire
}

#[derive(Debug, Deserialize)]
struct CodeEventsQuery {
    #[serde(alias = "after_seq")]
    after: Option<u64>,
}

async fn get_code_events(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<CodeEventsQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let initial_after = query.after.unwrap_or_else(|| {
        headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    });

    let (tx, rx) = mpsc::unbounded_channel::<WireCodeEvent>();
    let session_clone = Arc::clone(&session);
    tokio::spawn(async move {
        let mut cursor = initial_after;
        loop {
            let notified = session_clone.notify.notified();
            let pending: Vec<WireCodeEvent> = {
                let guard = session_clone
                    .events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .filter(|ev| ev.seq > cursor)
                    .cloned()
                    .collect()
            };
            for ev in pending {
                cursor = ev.seq;
                if tx.send(ev).is_err() {
                    return;
                }
            }
            if tx.is_closed() {
                return;
            }
            notified.await;
        }
    });

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|wire| (Ok::<_, Infallible>(wire.to_sse()), rx))
    }));
    Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

async fn post_code_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    let Some(session) = state.code_sessions.get(&session_id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("session_not_found: {session_id}"),
        );
    };
    if session.owner_user_id != caller.user_id && !caller.is_admin() {
        return api_error(
            StatusCode::FORBIDDEN,
            "forbidden: code session belongs to another user",
        );
    }

    let cancelled = match session.active_turn.lock() {
        Ok(guard) => {
            if let Some(ref sig) = *guard {
                sig.cancel();
                true
            } else {
                false
            }
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "active turn mutex poisoned",
            );
        }
    };

    Json(json!({
        "ok": true,
        "session_id": session_id,
        "cancelled": cancelled,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::display_clean_path;
    use std::path::Path;

    #[test]
    fn display_clean_path_strips_windows_verbatim_prefixes() {
        assert_eq!(
            display_clean_path(Path::new(r"\\?\C:\Users\demo\repo")),
            r"C:\Users\demo\repo"
        );
        assert_eq!(
            display_clean_path(Path::new(r"\\?\UNC\server\share\repo")),
            r"\\server\share\repo"
        );
        assert_eq!(
            display_clean_path(Path::new(r"C:\Users\demo\repo")),
            r"C:\Users\demo\repo"
        );
    }
}
