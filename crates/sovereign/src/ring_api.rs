use crate::server::{parse_approval_edits, AppState};
use crate::services::{agent_caller_from_caller, workstation_user_id};
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Value};
use sovereign_agent::ring::types::EditPlanRequest;
use sovereign_agent::ring::{
    create_contact, delete_contact, delete_memory, list_contacts, list_memory, now_utc_rfc3339,
    upsert_memory, AutoApprove, CreateMemoryV2Input, CreateRoutineInput, DecisionExtras,
    InsertTelemetryInput, JournalKind, PatchRoutineInput, Plan, RingError, RingEvent, RingInboxRow,
    RingRuntime, RoutineMissedPolicy, RoutineOverlapPolicy, RoutineRunLocation, RunMode, RunRow,
    RunStatus, StartRun, ABOUT_ME_CAP_CHARS, DEFAULT_MEMORY_CAP_CHARS,
};
use sovereign_kb::vault::Caller;
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/config", get(get_config))
        .route("/runs", post(post_runs).get(get_runs))
        .route("/runs/{run_id}", get(get_run))
        .route("/runs/{run_id}/events", get(get_run_events))
        .route("/runs/{run_id}/plan", post(post_plan_edit))
        .route("/runs/{run_id}/cancel", post(post_cancel))
        .route("/runs/{run_id}/resume", post(post_resume))
        .route("/runs/{run_id}/steer", post(post_steer))
        .route("/threads", get(get_threads))
        .route(
            "/threads/{thread_id}",
            get(get_thread_detail)
                .patch(patch_thread_route)
                .delete(delete_thread_route),
        )
        .route("/threads/{thread_id}/files", get(get_thread_files))
        .route("/files", get(get_ring_files))
        .route("/telemetry", get(get_telemetry).post(post_telemetry))
        .route("/profile", get(get_profile).put(put_profile))
        .route("/profile/{id}", delete(delete_profile_route))
        .route("/undo", get(get_undo_list))
        .route("/undo/{journal_id}", post(post_undo))
        .route("/recipes", get(get_recipes))
        .route("/memory", get(get_memory).post(post_memory))
        .route("/memory/{id}", delete(delete_memory_route))
        .route("/contacts", get(get_contacts).post(post_contacts))
        .route("/contacts/{id}", delete(delete_contact_route))
        .fallback(fallback_not_found)
        .layer(middleware::from_fn_with_state(state, require_ring_enabled))
}

/// Top-level Coworker REST routes (`CONTRACTS.md` §5.3, §5.4 & §5.6) merged under `/api` by `server.rs`.
pub fn coworker_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/routines", get(get_routines).post(post_routines))
        .route(
            "/routines/{id}",
            patch(patch_routine_route).delete(delete_routine_route),
        )
        .route("/routines/{id}/run", post(post_routine_run))
        .route("/routines/{id}/runs", get(get_routine_runs))
        .route(
            "/memory",
            get(get_coworker_memory).post(post_coworker_memory),
        )
        .route("/memory/clear", post(post_memory_clear_route))
        .route("/memory/journal", get(get_memory_journal_route))
        .route("/memory/undo/{journal_id}", post(post_memory_undo_route))
        .route(
            "/memory/{id}",
            patch(patch_coworker_memory).delete(delete_coworker_memory),
        )
        .route("/threads/{thread_id}/files", get(get_thread_files))
        .route("/threads/{thread_id}/close", post(post_thread_close))
        .route("/inbox", get(get_inbox))
        .route("/inbox/{item_id}/resolve", post(post_inbox_resolve))
        .layer(middleware::from_fn_with_state(state, require_ring_enabled))
}

async fn require_ring_enabled(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if state.ring.is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "ring_disabled" })),
        )
            .into_response();
    }
    next.run(req).await
}

async fn fallback_not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response()
}

fn ring_err_response(err: RingError) -> Response {
    let status = match err.code {
        "ring_disabled" | "not_found" | "run_not_found" | "thread_not_found"
        | "journal_not_found" => StatusCode::NOT_FOUND,
        "run_active" | "not_resumable" | "run_finished" | "step_not_pending" | "plan_changed"
        | "not_undoable" | "memory_full" => StatusCode::CONFLICT,
        "invalid_input" | "root_unavailable" => StatusCode::BAD_REQUEST,
        "policy_denied" | "pin_violation" => StatusCode::FORBIDDEN,
        "unavailable" | "mail_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let mut body = serde_json::Map::new();
    body.insert(
        "error".into(),
        Value::String(format!("{}: {}", err.code, err.message)),
    );
    if err.code == "run_active" {
        if let Some(id) = extract_active_run_id(&err.message) {
            body.insert("run_id".into(), Value::String(id.to_owned()));
        }
    }
    (status, Json(Value::Object(body))).into_response()
}

fn extract_active_run_id(msg: &str) -> Option<&str> {
    let start = msg.find("rr_")?;
    let rest = &msg[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn require_ring(state: &AppState) -> Result<Arc<RingRuntime>, Box<Response>> {
    state.ring.clone().ok_or_else(|| {
        Box::new(
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "ring_disabled" })),
            )
                .into_response(),
        )
    })
}

fn require_caller(caller: Option<Extension<Caller>>) -> Result<Caller, Box<Response>> {
    match caller {
        Some(Extension(c)) => Ok(c),
        None => Err(Box::new(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "unauthorized" })),
            )
                .into_response(),
        )),
    }
}

async fn get_config(State(state): State<AppState>) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let cfg = &state.config.ring;
    let user = workstation_user_id();
    let roots = ring.roots.root_infos();
    let missing_roots = ring.roots.missing().to_vec();

    let inbox_url = if cfg.mail.reader == "mailpit" {
        Some(cfg.mail.mailpit_api.clone())
    } else {
        None
    };

    let agents: Vec<Value> = state
        .bots
        .iter()
        .filter(|b| b.id != "lead")
        .map(|b| {
            json!({
                "id": b.id,
                "name": b.name,
                "role": b.description,
                "role_template": b.role_template,
                "persona": b.persona,
                "avatar_color": b.avatar_color,
                "avatar_glyph": b.avatar_glyph,
                "greeting": b.greeting,
                "skills": b.ring_tools,
            })
        })
        .collect();

    Json(json!({
        "enabled": cfg.enabled,
        "mode": cfg.mode,
        "hotkey": cfg.hotkey,
        "user": user,
        "roots": roots,
        "missing_roots": missing_roots,
        "mail": {
            "enabled": cfg.mail.enabled,
            "from_address": cfg.mail.from_address,
            "allowed_recipient_domains": cfg.mail.allowed_recipient_domains,
            "send_delay_secs": cfg.mail.send_delay_secs,
            "reader": cfg.mail.reader,
            "inbox_url": inbox_url,
        },
        "agents": agents,
        "limits": {
            "max_plan_steps": cfg.max_plan_steps,
            "max_delegation_depth": cfg.max_delegation_depth,
        },
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct PostRunBody {
    prompt: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    mode: RunMode,
    #[serde(default)]
    auto_approve: AutoApprove,
    #[serde(default = "default_client")]
    client: String,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    enable_thinking: bool,
    #[serde(default)]
    bot_id: Option<String>,
}

fn default_client() -> String {
    "api".to_owned()
}

async fn post_runs(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<PostRunBody>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    if state.agent_llm.is_none() {
        return ring_err_response(RingError::new(
            "unavailable",
            "Local LLM runtime is not configured in sovereign.toml",
        ));
    }

    if body.attachments.len() > 10 {
        return ring_err_response(RingError::invalid_input(
            "attachments must have at most 10 entries",
        ));
    }
    if !matches!(
        body.client.as_str(),
        "overlay" | "gui" | "cli" | "tui" | "api"
    ) {
        return ring_err_response(RingError::invalid_input(format!(
            "invalid client '{}'",
            body.client
        )));
    }
    let mut normalized_attachments = Vec::with_capacity(body.attachments.len());
    for att in &body.attachments {
        let trimmed = att.trim();
        let vp = if Path::new(trimmed).is_absolute() {
            match ring.roots.to_vpath(Path::new(trimmed)) {
                Ok(v) => v,
                Err(e) => return ring_err_response(e),
            }
        } else {
            match ring.roots.parse(trimmed) {
                Ok(v) => v,
                Err(e) => return ring_err_response(e),
            }
        };
        match ring.host.stat(&vp).await {
            Ok(Some(m)) if !m.is_dir => {}
            Ok(_) => {
                return ring_err_response(RingError::invalid_input(format!(
                    "attachment '{att}' not found or is a directory"
                )));
            }
            Err(e) => return ring_err_response(e),
        }
        normalized_attachments.push(vp.as_str().to_owned());
    }

    let user_id = caller.user_id.clone();
    let bot_id = body
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    match ring.start_run(StartRun {
        prompt: body.prompt,
        attachments: normalized_attachments,
        mode: body.mode,
        auto_approve: body.auto_approve,
        user_id,
        client: body.client,
        thread_id: body.thread_id,
        model_id: body
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        enable_thinking: body.enable_thinking,
        bot_id,
        caller: Some(agent_caller_from_caller(&caller)),
    }) {
        Ok(run_id) => {
            let row_meta = ring.get_run(&run_id).ok().flatten();
            let thread_id = row_meta.as_ref().and_then(|r| r.thread_id.clone());
            let turn_index = row_meta.as_ref().map(|r| r.turn_index).unwrap_or(1);
            (
                StatusCode::CREATED,
                Json(json!({
                    "run_id": run_id,
                    "thread_id": thread_id,
                    "turn_index": turn_index,
                    "events_url": format!("/api/ring/runs/{run_id}/events"),
                })),
            )
                .into_response()
        }
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct ListRunsQuery {
    limit: Option<usize>,
    status: Option<String>,
}

async fn get_runs(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ListRunsQuery>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let status = match query.status.as_deref() {
        Some(s) if !s.trim().is_empty() => match RunStatus::from_db(s.trim()) {
            Ok(st) => Some(st),
            Err(e) => return ring_err_response(RingError::invalid_input(e.message)),
        },
        _ => None,
    };
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let user_id = caller.user_id.clone();
    match ring.list_runs(&user_id, status, limit) {
        Ok(rows) => {
            let summaries: Vec<Value> = rows
                .into_iter()
                .map(|r| run_row_to_summary(&ring, &r))
                .collect();
            Json(json!({ "runs": summaries })).into_response()
        }
        Err(e) => ring_err_response(e),
    }
}

async fn get_run(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    let row = match ring.get_run(&run_id) {
        Ok(Some(r)) if r.user_id == user_id => r,
        Ok(Some(_)) => {
            return ring_err_response(RingError::policy_denied("run belongs to another user"))
        }
        Ok(None) => {
            return ring_err_response(RingError::not_found(
                "run_not_found",
                format!("run '{run_id}' not found"),
            ));
        }
        Err(e) => return ring_err_response(e),
    };

    let summary = run_row_to_summary(&ring, &row);
    let plan: Option<Plan> = row
        .plan_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());

    let events = ring.store.list_events_after(&run_id, 0).unwrap_or_default();
    let last_seq = events.last().map(|e| e.seq).unwrap_or(0);

    let pending_approval = if row.status == RunStatus::WaitingApproval {
        find_pending_approval_event(&events)
    } else {
        None
    };

    let delegations: Vec<Value> = events
        .iter()
        .filter(|e| e.event == "delegation")
        .map(|e| e.data.clone())
        .collect();
    let artifacts: Vec<Value> = events
        .iter()
        .filter(|e| e.event == "artifact")
        .map(|e| e.data.clone())
        .collect();

    Json(json!({
        "run": summary,
        "plan": plan,
        "pending_approval": pending_approval,
        "delegations": delegations,
        "artifacts": artifacts,
        "last_seq": last_seq,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    after: Option<i64>,
}

async fn get_run_events(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };

    // Owner check first: event streams must not leak across callers.
    match ring.get_run(&run_id) {
        Ok(Some(row)) if row.user_id == caller.user_id => {}
        Ok(Some(_)) => {
            return ring_err_response(RingError::policy_denied("run belongs to another user"))
        }
        Ok(None) => {
            return ring_err_response(RingError::not_found(
                "run_not_found",
                format!("run '{run_id}' not found"),
            ));
        }
        Err(e) => return ring_err_response(e),
    }

    let after_seq = query.after.unwrap_or_else(|| {
        headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0)
    });

    let rx = match ring.subscribe(&run_id, after_seq) {
        Ok(rx) => rx,
        Err(e) => return ring_err_response(e),
    };

    let sse_stream = futures_util::StreamExt::boxed(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| {
            let sse_ev = ring_event_to_sse(ev);
            (Ok::<_, Infallible>(sse_ev), rx)
        })
    }));

    Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

fn ring_event_to_sse(ev: RingEvent) -> Event {
    let data = ev.data.to_string();
    if ev.seq == 0 && matches!(ev.event.as_str(), "token" | "thinking" | "agent_thought") {
        Event::default().event(ev.event).data(data)
    } else {
        Event::default()
            .id(ev.seq.to_string())
            .event(ev.event)
            .data(data)
    }
}

async fn post_plan_edit(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
    payload: Result<Json<EditPlanRequest>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let user_id = caller.user_id.clone();
    match ring.edit_plan(&run_id, &user_id, body) {
        Ok(plan) => Json(json!({ "ok": true, "plan": plan })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.cancel(&run_id, &user_id) {
        Ok(()) => Json(json!({ "ok": true, "status": "cancelled" })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_resume(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.resume(&run_id, &user_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct SteerBody {
    action: String,
    #[serde(default)]
    note: Option<String>,
}

async fn post_steer(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(run_id): AxumPath<String>,
    payload: Result<Json<SteerBody>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let user_id = caller.user_id.clone();
    match ring.steer(&run_id, &user_id, &body.action, body.note.as_deref()) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ThreadsQuery {
    limit: Option<usize>,
    q: Option<String>,
    archived: Option<String>,
}

fn parse_archived_filter(raw: Option<&str>) -> Result<Option<bool>, Response> {
    let normalized = raw.map(str::trim).unwrap_or("").to_ascii_lowercase();
    match normalized.as_str() {
        "" | "false" => Ok(Some(false)),
        "true" => Ok(Some(true)),
        "all" => Ok(None),
        other => Err(ring_err_response(RingError::invalid_input(format!(
            "invalid archived filter '{other}' (expected true, false, or all)"
        )))),
    }
}

async fn get_threads(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ThreadsQuery>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let archived = match parse_archived_filter(query.archived.as_deref()) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let user_id = caller.user_id.clone();
    match ring
        .store
        .list_threads_filtered(&user_id, limit, query.q.as_deref(), archived)
    {
        Ok(threads) => Json(json!({ "threads": threads })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn get_thread_detail(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.store.get_thread_detail(&user_id, &thread_id) {
        Ok(Some(detail)) => {
            let runs: Vec<Value> = detail
                .runs
                .iter()
                .map(|r| run_row_to_summary(&ring, r))
                .collect();
            Json(json!({ "thread": detail.thread, "runs": runs })).into_response()
        }
        Ok(None) => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize, Default)]
struct PatchThreadBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
}

async fn patch_thread_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(thread_id): AxumPath<String>,
    payload: std::result::Result<Json<PatchThreadBody>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let user_id = caller.user_id.clone();
    match ring.store.patch_thread(
        &user_id,
        &thread_id,
        body.title.as_deref(),
        body.pinned,
        body.archived,
    ) {
        Ok(Some(thread)) => Json(json!({ "thread": thread })).into_response(),
        Ok(None) => match ring.store.get_thread_owner(&thread_id) {
            Ok(Some(owner)) if owner != user_id => {
                ring_err_response(RingError::policy_denied("thread belongs to another user"))
            }
            Ok(_) => ring_err_response(RingError::not_found(
                "thread_not_found",
                format!("thread '{thread_id}' not found"),
            )),
            Err(e) => ring_err_response(e),
        },
        Err(e) => ring_err_response(e),
    }
}

async fn delete_thread_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.store.delete_thread(&user_id, &thread_id) {
        Ok(true) => Json(json!({ "deleted": true, "id": thread_id })).into_response(),
        Ok(false) => match ring.store.get_thread_owner(&thread_id) {
            Ok(Some(owner)) if owner != user_id => {
                ring_err_response(RingError::policy_denied("thread belongs to another user"))
            }
            Ok(_) => ring_err_response(RingError::not_found(
                "thread_not_found",
                format!("thread '{thread_id}' not found"),
            )),
            Err(e) => ring_err_response(e),
        },
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize, Default)]
struct CloseThreadBody {
    #[serde(default)]
    bot_id: Option<String>,
}

async fn post_thread_close(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(thread_id): AxumPath<String>,
    body: Body,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return ring_err_response(RingError::invalid_input(format!("invalid close body: {e}")));
        }
    };
    let parsed_bot_id = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        None
    } else {
        match serde_json::from_slice::<CloseThreadBody>(&bytes) {
            Ok(b) => b
                .bot_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            Err(e) => {
                return ring_err_response(RingError::invalid_input(format!(
                    "invalid close JSON body: {e}"
                )));
            }
        }
    };

    let user_id = caller.user_id;
    match ring.store.get_thread_detail(&user_id, &thread_id) {
        Ok(None) => match ring.store.get_thread_owner(&thread_id) {
            Ok(Some(owner)) if owner != user_id => {
                ring_err_response(RingError::policy_denied("thread belongs to another user"))
            }
            Ok(_) => ring_err_response(RingError::not_found(
                "not_found",
                format!("thread '{thread_id}' not found"),
            )),
            Err(e) => ring_err_response(e),
        },
        Ok(Some(_)) => match ring
            .close_thread(
                &user_id,
                &thread_id,
                parsed_bot_id.as_deref().or(Some("lead")),
            )
            .await
        {
            Ok(written) => Json(json!({
                "ok": true,
                "thread_id": thread_id,
                "captured": written.len(),
            }))
            .into_response(),
            Err(e) => ring_err_response(e),
        },
        Err(e) => ring_err_response(e),
    }
}

async fn get_thread_files(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    match ring.store.get_thread_detail(&user_id, &thread_id) {
        Ok(None) => match ring.store.get_thread_owner(&thread_id) {
            Ok(Some(owner)) if owner != user_id => {
                ring_err_response(RingError::policy_denied("thread belongs to another user"))
            }
            Ok(_) => ring_err_response(RingError::not_found(
                "thread_not_found",
                format!("thread '{thread_id}' not found"),
            )),
            Err(e) => ring_err_response(e),
        },
        Ok(Some(_)) => match ring.store.list_thread_docs(&user_id, &thread_id) {
            Ok(docs) => {
                let files: Vec<Value> = docs
                    .into_iter()
                    .map(|d| {
                        json!({
                            "doc_handle": d.doc_handle,
                            "vpath": d.vpath,
                            "name": d.name,
                            "kind": d.kind,
                            "role": d.role,
                            "sha256": d.sha256,
                            "char_count": d.char_count,
                            "created_at": d.created_at,
                        })
                    })
                    .collect();
                Json(json!({ "thread_id": thread_id, "files": files })).into_response()
            }
            Err(e) => ring_err_response(e),
        },
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize, Default)]
struct RingFilesQuery {
    limit: Option<usize>,
    offset: Option<usize>,
}

async fn get_ring_files(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Query(query): Query<RingFilesQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    let is_admin = caller.is_admin();
    let threads = match ring.store.list_threads(&user_id, 100) {
        Ok(t) => t,
        Err(e) => return ring_err_response(e),
    };
    let mut files: Vec<Value> = Vec::new();
    for thread in &threads {
        match ring.store.list_thread_docs(&user_id, &thread.thread_id) {
            Ok(docs) => {
                for d in docs {
                    files.push(json!({
                        "id": d.doc_handle,
                        "name": d.name,
                        "kind": d.kind,
                        "vpath": d.vpath,
                        "bot_id": "",
                        "created_at": d.created_at,
                        "role": d.role,
                        "artifact_id": Value::Null,
                        "thread_id": d.thread_id,
                    }));
                }
            }
            Err(e) => return ring_err_response(e),
        }
    }
    for artifact in state.artifacts.list_for_caller(&user_id, is_admin) {
        let name = artifact
            .path
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&artifact.id)
            .to_owned();
        let kind = serde_json::to_value(&artifact.kind)
            .and_then(|v| match v {
                Value::String(s) => Ok(s),
                other => Ok(other.to_string()),
            })
            .unwrap_or_else(|_| "file".to_owned());
        files.push(json!({
            "id": artifact.id,
            "name": name,
            "kind": kind,
            "vpath": artifact.path,
            "bot_id": "",
            "created_at": now_utc_rfc3339(),
            "role": "produced",
            "artifact_id": artifact.id,
            "thread_id": Value::Null,
        }));
    }
    files.sort_by(|a, b| {
        a.get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .cmp(b.get("id").and_then(|v| v.as_str()).unwrap_or_default())
    });
    let total = files.len();
    let offset = query.offset.unwrap_or(0);
    let paged: Vec<Value> = match query.limit {
        Some(l) => {
            let lim = l.clamp(1, 200);
            files.into_iter().skip(offset).take(lim).collect()
        }
        None => files.into_iter().skip(offset).collect(),
    };
    let count = paged.len();
    Json(json!({ "files": paged, "total": total, "count": count })).into_response()
}

#[derive(Debug, Deserialize, Default)]
struct TelemetryQueryParams {
    q: Option<String>,
    scope: Option<String>,
    metric_key: Option<String>,
    limit: Option<usize>,
}

async fn get_telemetry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<TelemetryQueryParams>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let user_id = caller.user_id.clone();
    match ring.store.query_telemetry(
        &user_id,
        query.scope.as_deref(),
        query.q.as_deref(),
        query.metric_key.as_deref(),
        limit,
    ) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_telemetry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    payload: Result<Json<InsertTelemetryInput>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let user_id = caller.user_id.clone();
    let entry = match ring.store.insert_telemetry(&user_id, &body) {
        Ok(entry) => entry,
        Err(e) => return ring_err_response(e),
    };
    if let Err(err) = crate::server::append_ingest_audit(
        state.audit.clone(),
        json!({
            "kind": "ring_telemetry_recorded",
            "id": entry.id,
            "scope_id": entry.scope_id,
            "source": entry.source,
            "metric_key": entry.metric_key,
            "user_id": user_id,
        }),
    )
    .await
    {
        return ring_err_response(RingError::internal(format!(
            "failed recording telemetry audit event: {err}"
        )));
    }
    (StatusCode::CREATED, Json(json!({ "item": entry }))).into_response()
}

#[derive(Debug, Deserialize)]
struct PutProfileBody {
    category: String,
    key: String,
    value: String,
    #[serde(default = "default_profile_confidence")]
    confidence: f64,
}

fn default_profile_confidence() -> f64 {
    0.9
}

async fn get_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.store.list_profile(&user_id, false) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn put_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    payload: Result<Json<PutProfileBody>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let user_id = caller.user_id.clone();
    match ring.store.upsert_profile(
        &user_id,
        &body.category,
        &body.key,
        &body.value,
        "manual",
        body.confidence,
        false,
    ) {
        Ok(item) => Json(json!({ "item": item })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn delete_profile_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.store.delete_profile(&user_id, id) {
        Ok(deleted) if deleted => Json(json!({ "deleted": true })).into_response(),
        Ok(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "not_found", "deleted": false })),
        )
            .into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn get_undo_list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.list_undo(&user_id) {
        Ok(journals) => {
            let items: Vec<Value> = journals
                .into_iter()
                .map(|j| {
                    let op_count = if j.kind == JournalKind::Email {
                        1
                    } else {
                        ring.store
                            .load_journal(&j.journal_id)
                            .ok()
                            .flatten()
                            .map(|(_, ops)| {
                                ops.into_iter()
                                    .filter(|o| o.status == sovereign_agent::ring::OpStatus::Done)
                                    .count()
                            })
                            .unwrap_or(0)
                    };
                    let expires_at =
                        add_days_to_rfc3339(&j.created_at, state.config.ring.undo_retention_days);
                    json!({
                        "journal_id": j.journal_id,
                        "run_id": j.run_id,
                        "kind": j.kind,
                        "label": j.label,
                        "op_count": op_count,
                        "created_at": j.created_at,
                        "expires_at": expires_at,
                    })
                })
                .collect();
            Json(json!({ "journals": items })).into_response()
        }
        Err(e) => ring_err_response(e),
    }
}

async fn post_undo(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(journal_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match ring.undo(&journal_id, &user_id).await {
        Ok(res) => Json(json!({
            "ok": true,
            "undone": res.undone,
            "failed": res.failed,
        }))
        .into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn get_recipes(State(state): State<AppState>) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let mail_enabled = state.config.ring.mail.enabled;
    let list: Vec<Value> = ring
        .recipes
        .iter()
        .filter(|r| r.valid)
        .map(|r| {
            let available = if r.family == "email" {
                mail_enabled
            } else {
                true
            };
            json!({
                "id": r.id,
                "title": r.title,
                "description": r.description,
                "family": r.family,
                "examples": r.matcher.examples,
                "available": available,
            })
        })
        .collect();
    Json(json!({ "recipes": list })).into_response()
}

#[derive(Deserialize)]
struct PostMemoryBody {
    kind: String,
    key: String,
    value: String,
}

async fn get_memory(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match list_memory(&ring.store, &user_id) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_memory(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<PostMemoryBody>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match upsert_memory(
        &ring.store,
        &user_id,
        &body.kind,
        &body.key,
        &body.value,
        None,
    ) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn delete_memory_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match delete_memory(&ring.store, &user_id, id) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Deserialize, Default)]
struct CoworkerMemoryQuery {
    bot_id: Option<String>,
}

#[derive(Deserialize)]
struct PostCoworkerMemoryBody {
    #[serde(default = "default_coworker_target")]
    target: String,
    #[serde(default)]
    bot_id: Option<String>,
    kind: String,
    key: String,
    value: String,
    #[serde(default)]
    inclusion: Option<String>,
    #[serde(default)]
    expires_at: Option<String>,
}

fn default_coworker_target() -> String {
    "coworker".to_owned()
}

#[derive(Deserialize, Default)]
struct PatchMemoryBody {
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    inclusion: Option<String>,
}

#[derive(Deserialize, Default)]
struct DeleteCoworkerMemoryQuery {
    #[serde(default = "default_coworker_target")]
    target: String,
}

#[derive(Deserialize, Default)]
struct ClearMemoryBody {
    #[serde(default = "default_coworker_target")]
    target: String,
    #[serde(default)]
    bot_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct MemoryJournalQuery {
    limit: Option<usize>,
}

fn coworker_cap_for_bot(ring: &RingRuntime, bot_id: Option<&str>) -> usize {
    let Some(bid) = bot_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_MEMORY_CAP_CHARS;
    };
    ring.personas
        .iter()
        .find(|b| b.id == bid)
        .map(|b| b.memory_cap_chars)
        .filter(|&c| c > 0)
        .unwrap_or(DEFAULT_MEMORY_CAP_CHARS)
}

async fn get_coworker_memory(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Query(query): Query<CoworkerMemoryQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    let cap = coworker_cap_for_bot(&ring, query.bot_id.as_deref());
    match ring
        .store
        .list_memory_v2(&user_id, query.bot_id.as_deref(), cap)
    {
        Ok(grouped) => Json(grouped).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_coworker_memory(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Json(body): Json<PostCoworkerMemoryBody>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    let cap = if matches!(body.target.trim(), "about_me" | "profile") {
        ABOUT_ME_CAP_CHARS
    } else {
        coworker_cap_for_bot(&ring, body.bot_id.as_deref())
    };
    match ring.store.create_memory_v2_for_user(
        &user_id,
        &CreateMemoryV2Input {
            target: &body.target,
            bot_id: body.bot_id.as_deref(),
            kind: &body.kind,
            key: &body.key,
            value: &body.value,
            inclusion: body.inclusion.as_deref(),
            expires_at: body.expires_at.as_deref(),
            cap_chars: cap,
            source_run_id: None,
            tainted: false,
        },
    ) {
        Ok(res) => (StatusCode::CREATED, Json(res)).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn patch_coworker_memory(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<i64>,
    Json(body): Json<PatchMemoryBody>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    let bot_id_opt = ring
        .store
        .list_memory_items(&user_id)
        .ok()
        .and_then(|items| items.into_iter().find(|i| i.id == id))
        .and_then(|i| i.bot_id);
    let cap = coworker_cap_for_bot(&ring, bot_id_opt.as_deref());
    match ring.store.patch_memory_v2(
        &user_id,
        id,
        body.value.as_deref(),
        body.inclusion.as_deref(),
        cap,
    ) {
        Ok(res) => Json(res).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn delete_coworker_memory(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<i64>,
    Query(query): Query<DeleteCoworkerMemoryQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    match ring.store.delete_memory_v2(&user_id, id, &query.target) {
        Ok(journal_id) => {
            Json(json!({ "deleted": true, "journal_id": journal_id })).into_response()
        }
        Err(e) => ring_err_response(e),
    }
}

async fn post_memory_clear_route(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Json(body): Json<ClearMemoryBody>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    match ring
        .store
        .clear_memory_v2(&caller.user_id, &body.target, body.bot_id.as_deref())
    {
        Ok((cleared, journal_id)) => {
            Json(json!({ "cleared": cleared, "journal_id": journal_id })).into_response()
        }
        Err(e) => ring_err_response(e),
    }
}

async fn get_memory_journal_route(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Query(query): Query<MemoryJournalQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    match ring.store.list_memory_journal(&user_id, limit) {
        Ok(entries) => Json(json!({ "entries": entries })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_memory_undo_route(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(journal_id): AxumPath<String>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id;
    match ring.store.undo_memory_journal(&user_id, &journal_id) {
        Ok(_) => Json(json!({ "undone": true, "journal_id": journal_id })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Deserialize, Default)]
struct RoutinesQuery {
    bot_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct RoutineRunsQuery {
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct PostRoutineBody {
    bot_id: String,
    title_sentence: String,
    #[serde(default = "default_routine_trigger_kind")]
    trigger_kind: String,
    schedule: String,
    #[serde(default)]
    recipe_id: Option<String>,
    #[serde(default)]
    slots_json: Option<Value>,
    #[serde(default = "default_routine_mode")]
    mode: String,
    #[serde(default)]
    watch_query_json: Option<Value>,
    #[serde(default)]
    quiet_hours: String,
    #[serde(default)]
    missed_policy: Option<String>,
    #[serde(default)]
    overlap_policy: Option<String>,
    #[serde(default)]
    run_location: Option<String>,
    #[serde(default)]
    until_at: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
}

fn default_routine_trigger_kind() -> String {
    "schedule".to_owned()
}

fn default_routine_mode() -> String {
    "tell".to_owned()
}

#[derive(Deserialize)]
struct PatchRoutineBody {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    quiet_hours: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    missed_policy: Option<String>,
    #[serde(default)]
    overlap_policy: Option<String>,
    #[serde(default)]
    run_location: Option<String>,
    #[serde(default)]
    until_at: Option<Option<String>>,
}

fn json_field_or_empty(v: Option<Value>) -> String {
    match v {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                "{}".to_owned()
            } else {
                s
            }
        }
        Some(other) => other.to_string(),
    }
}

async fn get_routines(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    Query(query): Query<RoutinesQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    match ring
        .store
        .list_routines(&caller.user_id, query.bot_id.as_deref())
    {
        Ok(routines) => Json(json!({ "routines": routines })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_routines(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    payload: std::result::Result<Json<PostRoutineBody>, JsonRejection>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let missed = match body
        .missed_policy
        .as_deref()
        .map(RoutineMissedPolicy::parse)
        .transpose()
    {
        Ok(m) => m.unwrap_or_default(),
        Err(e) => return ring_err_response(e),
    };
    let overlap = match body
        .overlap_policy
        .as_deref()
        .map(RoutineOverlapPolicy::parse)
        .transpose()
    {
        Ok(o) => o.unwrap_or_default(),
        Err(e) => return ring_err_response(e),
    };
    let run_location = match body
        .run_location
        .as_deref()
        .map(RoutineRunLocation::parse)
        .transpose()
    {
        Ok(l) => l.unwrap_or_default(),
        Err(e) => return ring_err_response(e),
    };
    let recipe_id = body
        .recipe_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("freeform")
        .to_owned();
    let inp = CreateRoutineInput {
        user_id: caller.user_id,
        bot_id: body.bot_id,
        title_sentence: body.title_sentence,
        trigger_kind: body.trigger_kind,
        schedule: body.schedule,
        recipe_id,
        slots_json: json_field_or_empty(body.slots_json),
        mode: body.mode,
        watch_query_json: json_field_or_empty(body.watch_query_json),
        quiet_hours: body.quiet_hours,
        missed_policy: missed,
        overlap_policy: overlap,
        run_location,
        until_at: body.until_at,
        next_run_at: None,
        created_from_run_id: None,
        thread_id: body.thread_id,
    };
    match ring.store.insert_routine(&inp) {
        Ok(routine) => (StatusCode::CREATED, Json(json!({ "routine": routine }))).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn patch_routine_route(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<String>,
    payload: std::result::Result<Json<PatchRoutineBody>, JsonRejection>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match payload {
        Ok(j) => j,
        Err(rej) => return ring_err_response(RingError::invalid_input(rej.body_text())),
    };
    let missed = match body
        .missed_policy
        .as_deref()
        .map(RoutineMissedPolicy::parse)
        .transpose()
    {
        Ok(m) => m,
        Err(e) => return ring_err_response(e),
    };
    let overlap = match body
        .overlap_policy
        .as_deref()
        .map(RoutineOverlapPolicy::parse)
        .transpose()
    {
        Ok(o) => o,
        Err(e) => return ring_err_response(e),
    };
    let run_location = match body
        .run_location
        .as_deref()
        .map(RoutineRunLocation::parse)
        .transpose()
    {
        Ok(l) => l,
        Err(e) => return ring_err_response(e),
    };
    let patch = PatchRoutineInput {
        enabled: body.enabled,
        schedule: body.schedule,
        quiet_hours: body.quiet_hours,
        mode: body.mode,
        missed_policy: missed,
        overlap_policy: overlap,
        run_location,
        until_at: body.until_at,
        next_run_at: None,
    };
    match ring.store.patch_routine(&caller.user_id, &id, &patch) {
        Ok(Some(routine)) => Json(json!({ "routine": routine })).into_response(),
        Ok(None) => ring_err_response(RingError::not_found(
            "not_found",
            format!("routine '{id}' not found"),
        )),
        Err(e) => ring_err_response(e),
    }
}

async fn delete_routine_route(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    match ring.store.delete_routine(&caller.user_id, &id) {
        Ok(true) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Ok(false) => ring_err_response(RingError::not_found(
            "not_found",
            format!("routine '{id}' not found"),
        )),
        Err(e) => ring_err_response(e),
    }
}

async fn post_routine_run(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let now = now_utc_rfc3339();
    match ring.trigger_routine_now(&caller.user_id, &id, &now).await {
        Ok(routine_run) => Json(json!({ "routine_run": routine_run })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn get_routine_runs(
    State(state): State<AppState>,
    caller_ext: Option<Extension<Caller>>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<RoutineRunsQuery>,
) -> Response {
    let caller = match require_caller(caller_ext) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    match ring.store.get_routine_for_user(&caller.user_id, &id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return ring_err_response(RingError::not_found(
                "not_found",
                format!("routine '{id}' not found"),
            ))
        }
        Err(e) => return ring_err_response(e),
    }
    let limit = query.limit.unwrap_or(20).clamp(1, 200);
    match ring.store.list_routine_runs(&id, limit) {
        Ok(runs) => Json(json!({ "runs": runs })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Deserialize, Default)]
struct ContactsQuery {
    q: Option<String>,
}

#[derive(Deserialize)]
struct PostContactBody {
    name: String,
    email: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    aliases: String,
}

async fn get_contacts(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<ContactsQuery>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match list_contacts(&ring.store, &user_id, q.q.as_deref()) {
        Ok(contacts) => Json(json!({ "contacts": contacts })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn post_contacts(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<PostContactBody>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match create_contact(
        &ring.store,
        &user_id,
        &body.name,
        &body.email,
        &body.role,
        &body.aliases,
        "manual",
        &state.config.ring.mail.allowed_recipient_domains,
    ) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => ring_err_response(e),
    }
}

async fn delete_contact_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let user_id = caller.user_id.clone();
    match delete_contact(&ring.store, &user_id, id) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => ring_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct InboxQuery {
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct InboxResolveBody {
    action: String,
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    edits: Option<Value>,
}

fn inbox_row_to_json(row: &RingInboxRow) -> Value {
    let ref_val = serde_json::from_str::<Value>(&row.ref_json).unwrap_or_else(|_| json!({}));
    json!({
        "item_id": row.item_id,
        "tab": row.tab,
        "source": row.source,
        "thread_id": row.thread_id,
        "run_id": row.run_id,
        "routine_id": row.routine_id,
        "card_id": row.card_id,
        "title": row.title,
        "summary": row.summary,
        "ref_json": ref_val,
        "read_at": row.read_at,
        "resolved_at": row.resolved_at,
        "created_at": row.created_at,
    })
}

async fn get_inbox(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<InboxQuery>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let tab = query
        .tab
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(t) = tab {
        if !matches!(t, "needs_you" | "fyi" | "done") {
            return ring_err_response(RingError::invalid_input(format!("invalid inbox tab '{t}'")));
        }
    }
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let user_id = caller.user_id.clone();
    let items = match ring.store.list_inbox(&user_id, tab, limit) {
        Ok(rows) => rows.iter().map(inbox_row_to_json).collect::<Vec<_>>(),
        Err(e) => return ring_err_response(e),
    };
    let (needs_you, fyi, done) = match ring.store.count_inbox_tabs(&user_id) {
        Ok(c) => c,
        Err(e) => return ring_err_response(e),
    };
    Json(json!({
        "items": items,
        "counts": {
            "needs_you": needs_you,
            "fyi": fyi,
            "done": done,
        },
    }))
    .into_response()
}

async fn post_inbox_resolve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(item_id): AxumPath<String>,
    body: Result<Json<InboxResolveBody>, JsonRejection>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let Json(body) = match body {
        Ok(v) => v,
        Err(e) => {
            return ring_err_response(RingError::invalid_input(format!("invalid json body: {e}")));
        }
    };
    let action = body.action.trim();
    if !matches!(
        action,
        "approve_once" | "approve_always" | "deny" | "answer" | "dismiss"
    ) {
        return ring_err_response(RingError::invalid_input(format!(
            "invalid inbox action '{action}'"
        )));
    }
    let item = match ring.store.get_inbox_item(&item_id) {
        Ok(Some(row)) => row,
        Ok(None) => {
            return ring_err_response(RingError::not_found(
                "not_found",
                format!("inbox item '{item_id}' not found"),
            ));
        }
        Err(e) => return ring_err_response(e),
    };
    if item.user_id != caller.user_id && !caller.is_admin() {
        return ring_err_response(RingError::policy_denied(
            "inbox item belongs to another user",
        ));
    }

    let mut ref_obj = serde_json::from_str::<Value>(&item.ref_json)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let card = match item.card_id.as_deref() {
        Some(cid) => match ring.store.get_card(cid) {
            Ok(c) => c,
            Err(e) => return ring_err_response(e),
        },
        None => None,
    };
    let card_payload = card
        .as_ref()
        .and_then(|c| serde_json::from_str::<Value>(&c.payload_json).ok());
    let is_strict = ref_obj
        .get("tier")
        .and_then(|v| v.as_str())
        .is_some_and(|t| t == "strict")
        || ref_obj
            .get("preview")
            .and_then(|p| p.get("kind"))
            .and_then(|v| v.as_str())
            .is_some_and(|k| k == "email")
        || card_payload.as_ref().is_some_and(|p| {
            p.get("tier").and_then(|v| v.as_str()) == Some("strict")
                || p.pointer("/preview/kind").and_then(|v| v.as_str()) == Some("email")
                || p.get("tool").and_then(|v| v.as_str()) == Some("email_send")
        });
    if action == "approve_always" && is_strict {
        return ring_err_response(RingError::policy_denied(
            "always_allow is not allowed on strict actions",
        ));
    }

    let mut card_status = if action == "deny" {
        "denied".to_owned()
    } else {
        "resolved".to_owned()
    };

    if let Some(ref c) = card {
        if c.status == "expired" || c.status == "inactive" {
            card_status = c.status.clone();
        } else if c.status == "pending" {
            let approval_id = c
                .approval_id
                .as_deref()
                .or_else(|| ref_obj.get("approval_id").and_then(|v| v.as_str()));
            if let Some(aid) = approval_id {
                if let Some(edits_val) = body.edits.clone() {
                    let parsed = match parse_approval_edits(Some(edits_val)) {
                        Ok(edits) => edits,
                        Err(e) => return ring_err_response(RingError::invalid_input(e)),
                    };
                    ring.set_decision_extras(
                        aid,
                        DecisionExtras {
                            edits: parsed,
                            exclude_ops: Vec::new(),
                        },
                    );
                }
                let allow = matches!(action, "approve_once" | "approve_always");
                let _ = state.approvals.resolve(aid, allow);
            }
            let resolution_json = json!({
                "action": action,
                "answer": body.answer,
                "edits": body.edits,
            })
            .to_string();
            let _ = ring
                .store
                .update_card_status(&c.card_id, &card_status, Some(&resolution_json));
        } else {
            card_status = c.status.clone();
        }
    }

    ref_obj.insert("card_status".into(), Value::String(card_status.clone()));
    ref_obj.insert("resolution".into(), Value::String(action.to_owned()));
    if let Some(ref ans) = body.answer {
        ref_obj.insert("answer".into(), Value::String(ans.clone()));
    }
    if let Some(ref ed) = body.edits {
        ref_obj.insert("edits".into(), ed.clone());
    }
    let updated_ref = Value::Object(ref_obj).to_string();
    let updated = match ring
        .store
        .resolve_inbox_item(&item.item_id, "done", &updated_ref)
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            return ring_err_response(RingError::not_found(
                "not_found",
                format!("inbox item '{}' not found", item.item_id),
            ));
        }
        Err(e) => return ring_err_response(e),
    };
    Json(json!({
        "item": inbox_row_to_json(&updated),
        "card_status": card_status,
    }))
    .into_response()
}

fn run_stage_from_row_and_events(row: &RunRow, events: &[RingEvent]) -> Value {
    let mut active_agent: Option<String> = None;
    let mut last_agent: Option<String> = None;
    for ev in events {
        if ev.event == "delegation" {
            if let Some(bot) = ev.data.get("bot_id").and_then(|v| v.as_str()) {
                let st = ev.data.get("status").and_then(|v| v.as_str()).unwrap_or("");
                if !bot.is_empty() {
                    last_agent = Some(bot.to_owned());
                    if st == "started" {
                        active_agent = Some(bot.to_owned());
                    } else if active_agent.as_deref() == Some(bot) {
                        active_agent = None;
                    }
                }
            }
        } else if ev.event == "step_started" {
            if let Some(agent) = ev
                .data
                .get("agent_path")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.last())
                .and_then(|v| v.as_str())
            {
                if !agent.is_empty() {
                    last_agent = Some(agent.to_owned());
                }
            }
        }
    }
    let label = if row.status == RunStatus::Running {
        active_agent.or(last_agent)
    } else {
        last_agent.or(active_agent)
    }
    .unwrap_or_else(|| "lead".to_owned())
    .to_ascii_uppercase();

    let status = match row.status {
        RunStatus::Completed => "COMPLETED",
        RunStatus::Partial => "PARTIAL",
        RunStatus::Failed => "FAILED",
        RunStatus::Cancelled => "CANCELLED",
        RunStatus::WaitingApproval => "WAITING_APPROVAL",
        RunStatus::Interrupted => "INTERRUPTED",
        RunStatus::Running => "RUNNING",
    };

    json!({
        "label": label,
        "status": status,
    })
}

fn run_row_to_summary(ring: &RingRuntime, row: &RunRow) -> Value {
    let undoable = ring
        .store
        .list_undoable_journals_for_run(&row.run_id)
        .unwrap_or_default();
    let events = ring
        .store
        .list_events_after(&row.run_id, 0)
        .unwrap_or_default();
    let stage = run_stage_from_row_and_events(row, &events);
    json!({
        "run_id": row.run_id,
        "thread_id": row.thread_id,
        "turn_index": row.turn_index,
        "thinking_summary": row.thinking_summary,
        "prompt": row.prompt,
        "status": row.status,
        "stage": stage,
        "route": row.route_kind,
        "recipe_id": row.recipe_id,
        "created_at": row.created_at,
        "finished_at": row.finished_at,
        "summary": row.summary,
        "undoable": undoable,
    })
}

fn find_pending_approval_event(events: &[RingEvent]) -> Option<Value> {
    let mut last_req: Option<&Value> = None;
    let mut resolved_ids = std::collections::HashSet::new();
    for ev in events {
        if ev.event == "approval_required" {
            last_req = Some(&ev.data);
        } else if ev.event == "approval_resolved" {
            if let Some(id) = ev.data.get("id").and_then(|v| v.as_str()) {
                resolved_ids.insert(id.to_owned());
            }
        }
    }
    let req = last_req?;
    let id = req.get("id").and_then(|v| v.as_str())?;
    if resolved_ids.contains(id) {
        None
    } else {
        Some(req.clone())
    }
}

fn add_days_to_rfc3339(ts: &str, days: u32) -> String {
    let Some((date_part, time_part)) = ts.split_once('T') else {
        return ts.to_owned();
    };
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d)) = (
        parts.next().and_then(|s| s.parse::<i64>().ok()),
        parts.next().and_then(|s| s.parse::<i64>().ok()),
        parts.next().and_then(|s| s.parse::<i64>().ok()),
    ) else {
        return ts.to_owned();
    };
    // Howard Hinnant civil-from-days / days-from-civil (UTC).
    let y0 = y - if m <= 2 { 1 } else { 0 };
    let era = y0.div_euclid(400);
    let yoe = y0.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let z = era * 146097 + doe - 719468 + i64::from(days);

    let z2 = z + 719468;
    let era2 = z2.div_euclid(146097);
    let doe2 = z2.rem_euclid(146097);
    let yoe2 = (doe2 - doe2 / 1460 + doe2 / 36524 - doe2 / 146096) / 365;
    let y2 = yoe2 + era2 * 400;
    let doy2 = doe2 - (365 * yoe2 + yoe2 / 4 - yoe2 / 100);
    let mp = (5 * doy2 + 2) / 153;
    let d2 = doy2 - (153 * mp + 2) / 5 + 1;
    let m2 = mp + if mp < 10 { 3 } else { -9 };
    let y_out = y2 + if m2 <= 2 { 1 } else { 0 };
    format!("{y_out:04}-{m2:02}-{d2:02}T{time_part}")
}

#[cfg(test)]
mod cw01_stage_tests {
    use super::*;
    use sovereign_agent::ring::{LocalFileHost, RingRoots, RingRuntimeConfig, RingStore};
    use sovereign_agent::{AgentAuditSink, AgentLlm, ApprovalHub};
    use sovereign_llm::{CompletionOptions, CompletionResponse};
    use sovereign_types::{ChatMessage, ModelRole, Result as SovResult};
    use std::collections::BTreeMap;
    use tokio::sync::mpsc;

    struct NullLlm;
    #[async_trait::async_trait]
    impl AgentLlm for NullLlm {
        async fn stream_completion(
            &self,
            _r: ModelRole,
            _m: Vec<ChatMessage>,
            _o: CompletionOptions,
            _tx: mpsc::UnboundedSender<String>,
        ) -> SovResult<CompletionResponse> {
            unreachable!()
        }
    }

    struct NullAudit;
    impl AgentAuditSink for NullAudit {
        fn record_event(&self, _p: Value) -> SovResult<u64> {
            Ok(1)
        }
    }

    #[test]
    fn run_summary_stage_never_says_failed_when_run_is_completed() {
        let dir =
            std::env::temp_dir().join(format!("maos_cw01_api_{}", uuid::Uuid::new_v4().simple()));
        let ws = dir.join("ws");
        let dd = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&dd).unwrap();
        let mut rmap = BTreeMap::new();
        rmap.insert(
            "desktop".into(),
            dir.join("desktop").to_string_lossy().into_owned(),
        );
        std::fs::create_dir_all(dir.join("desktop")).unwrap();
        let roots =
            Arc::new(RingRoots::from_config(&rmap, &ws, std::slice::from_ref(&dd)).unwrap());
        let host = Arc::new(LocalFileHost::new((*roots).clone(), dd.join("q")));
        let store = Arc::new(RingStore::open(dd.join("ring.sqlite")).unwrap());
        let rt = RingRuntime::new(
            Arc::clone(&store),
            host,
            roots,
            dd.join("q"),
            Vec::new(),
            Arc::new(NullLlm),
            Arc::new(ApprovalHub::new()),
            Arc::new(NullAudit),
            RingRuntimeConfig::default(),
        );
        let row = RunRow {
            run_id: "rr_stage_1".to_owned(),
            user_id: "local:test".to_owned(),
            client: "gui".to_owned(),
            prompt: "Ask analyst to check data".to_owned(),
            mode: RunMode::Run,
            auto_approve: AutoApprove::Safe,
            status: RunStatus::Completed,
            route_kind: Some("planner".to_owned()),
            recipe_id: None,
            parent_run_id: None,
            depth: 0,
            plan_json: None,
            state_json: None,
            summary: Some("Done".to_owned()),
            created_at: "2026-12-08T10:00:00Z".to_owned(),
            updated_at: "2026-12-08T10:00:05Z".to_owned(),
            finished_at: Some("2026-12-08T10:00:05Z".to_owned()),
            thread_id: None,
            turn_index: 0,
            thinking_summary: None,
        };
        store.insert_run(&row).unwrap();
        store
            .append_event(
                "rr_stage_1",
                "delegation",
                &json!({ "bot_id": "analyst", "status": "failed" }),
            )
            .unwrap();
        let sum = run_row_to_summary(&rt, &row);
        assert_eq!(sum["stage"]["label"], json!("ANALYST"));
        assert_eq!(sum["stage"]["status"], json!("COMPLETED"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
