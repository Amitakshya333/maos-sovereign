use crate::config::{IpCidr, RingMailConfig};
use crate::ring_mail_relay::probe_mail_endpoint;
use crate::server::{parse_approval_edits, AppState};
use sovereign_safety::{default_user_mail_secret_path, store_secret_scoped};
use crate::services::agent_caller_from_caller;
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
    RunStatus, StartRun, MailAccountRow, MailMessageRow, MailPeerRow, RingStore,
    validate_contact_email, ABOUT_ME_CAP_CHARS, DEFAULT_MEMORY_CAP_CHARS,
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
        .route("/activity", get(get_activity))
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
        .route(
            "/contacts/{id}",
            delete(delete_contact_route).patch(patch_contact_route),
        )
        .route("/mail/messages", get(get_mail_messages))
        .route("/mail/messages/{msg_id}", get(get_mail_message_detail))
        .route("/mail/messages/{msg_id}/read", post(post_mail_read))
        .route("/mail/accounts", get(get_mail_accounts))
        .route(
            "/mail/accounts/{user_id}",
            axum::routing::put(put_mail_account).delete(delete_mail_account_route),
        )
        .route("/mail/peers", get(get_mail_peers).post(post_mail_peer))
        .route("/mail/peers/{peer_id}", delete(delete_mail_peer_route))
        .route("/mail/test", post(post_mail_test))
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

fn ring_error_status(code: &str) -> StatusCode {
    match code {
        "ring_disabled" | "not_found" | "mail_not_found" | "run_not_found" | "thread_not_found"
        | "journal_not_found" => StatusCode::NOT_FOUND,
        "run_active" | "not_resumable" | "run_finished" | "step_not_pending" | "plan_changed"
        | "not_undoable" | "memory_full" => StatusCode::CONFLICT,
        "invalid_input" | "root_unavailable" => StatusCode::BAD_REQUEST,
        "policy_denied" | "pin_violation" | "mail_policy" => StatusCode::FORBIDDEN,
        "unavailable" | "mail_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn ring_error_pair(err: RingError) -> (StatusCode, Value) {
    let status = ring_error_status(err.code);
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
    (status, Value::Object(body))
}

fn ring_err_response(err: RingError) -> Response {
    let (status, body) = ring_error_pair(err);
    (status, Json(body)).into_response()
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

async fn get_config(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let cfg = &state.config.ring;
    let roots = ring.roots.root_infos();
    let missing_roots = ring.roots.missing().to_vec();

    let inbox_url = if cfg.mail.reader == "mailpit" {
        Some(cfg.mail.mailpit_api.clone())
    } else {
        None
    };

    let current_mail_address = ring
        .store
        .get_mail_account(&caller.user_id)
        .ok()
        .flatten()
        .map(|account| account.email_address);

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

    let mut body = json!({
        "enabled": cfg.enabled,
        "mode": cfg.mode,
        "hotkey": cfg.hotkey,
        "user": caller.user_id.clone(),
        "current_user_id": caller.user_id.clone(),
        "roots": roots,
        "missing_roots": missing_roots,
        "mail": {
            "enabled": cfg.mail.enabled,
            "from_address": cfg.mail.from_address,
            "allowed_recipient_domains": cfg.mail.allowed_recipient_domains,
            "send_delay_secs": cfg.mail.send_delay_secs,
            "reader": cfg.mail.reader,
            "inbox_url": inbox_url,
            "allowed_host_cidrs": cfg
                .mail
                .allowed_host_cidrs
                .iter()
                .map(|c| c.to_cidr_string())
                .collect::<Vec<_>>(),
            "ca_cert_path": cfg
                .mail
                .ca_cert_path
                .as_ref()
                .map(|p| p.display().to_string()),
            "relay_enabled": cfg.mail.relay_enabled,
        },
        "agents": agents,
        "limits": {
            "max_plan_steps": cfg.max_plan_steps,
            "max_delegation_depth": cfg.max_delegation_depth,
        },
    });
    if let Some(address) = current_mail_address {
        body["current_mail_address"] = json!(address);
    }
    Json(body).into_response()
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
            "The AI engine is not running: the file set as llama_server_bin in sovereign.toml was not found, or no model is set up. Fix that path and restart the app.",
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

/// Tells a small always-on surface (the notch) that this user's runs changed, whoever
/// started them, so it never has to poll.
async fn get_activity(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let rx = ring.runs_changed.subscribe();
    let live = stream::unfold(
        (rx, ring, caller.user_id),
        |(mut rx, ring, user)| async move {
            loop {
                let mine = match rx.recv().await {
                    Ok(run_id) => {
                        matches!(ring.get_run(&run_id), Ok(Some(row)) if row.user_id == user)
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                };
                if mine {
                    let event = Event::default().event("runs_changed").data("{}");
                    return Some((Ok::<_, Infallible>(event), (rx, ring, user)));
                }
            }
        },
    );
    Sse::new(live)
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

fn parse_archived_filter(raw: Option<&str>) -> Result<Option<bool>, String> {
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
        Err(msg) => return ring_err_response(RingError::invalid_input(msg)),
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
        Err(e) if e.code == "policy_denied" => ring_err_response(RingError::not_found(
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
        Ok(None) => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
        Err(e) if e.code == "policy_denied" => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
        Ok(false) => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
        Err(e) if e.code == "policy_denied" => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
        Ok(None) => ring_err_response(RingError::not_found(
            "not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
        Err(e) if e.code == "policy_denied" => ring_err_response(RingError::not_found(
            "not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
        Ok(None) => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
        Err(e) if e.code == "policy_denied" => ring_err_response(RingError::not_found(
            "thread_not_found",
            format!("thread '{thread_id}' not found"),
        )),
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
            .map(|v| match v {
                Value::String(s) => s,
                other => other.to_string(),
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

// ---- Mail REST (Wave 2, caller-scoped) ----
// Every core takes the authenticated `Caller` and queries strictly by
// `caller.user_id`. `is_admin` NEVER widens mailbox reads (no admin body
// access, no admin mark-read); the admin gate applies only to account /
// peer / test administration.

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
struct UpsertMailAccountBody {
    email_address: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    smtp_username: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    password: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct UpsertPeerBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    tls_mode: Option<String>,
    #[serde(default)]
    allowed_domains: Option<Vec<String>>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    peer_id: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    cidr: Option<String>,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    ca_cert_path: Option<String>,
    #[serde(default)]
    ca_pem_path: Option<String>,
    #[serde(default)]
    tls_fingerprint: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    shared_key: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    generate_key: Option<bool>,
    #[serde(default)]
    return_key: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PatchContactBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    aliases: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MailListQuery {
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct MailTestBody {
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
}

fn admin_only_pair() -> (StatusCode, Value) {
    ring_error_pair(RingError::policy_denied("admin_required"))
}

fn mail_account_json(data_dir: &Path, account: &MailAccountRow) -> Value {
    json!({
        "user_id": account.user_id,
        "email_address": account.email_address,
        "display_name": account.display_name,
        "smtp_username": account.smtp_username,
        "enabled": account.enabled,
        "has_password": default_user_mail_secret_path(data_dir, &account.user_id).exists(),
    })
}

fn mail_snippet(body: &str) -> String {
    let collapsed: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(140).collect()
}

fn mail_summary_json(row: &MailMessageRow) -> Value {
    json!({
        "id": row.msg_id,
        "folder": row.folder,
        "from_address": row.from_addr,
        "to_addresses": row.to,
        "cc_addresses": row.cc,
        "subject": row.subject,
        "snippet": mail_snippet(&row.body_text),
        "source": row.source,
        "unread": !row.is_read,
        "sent_at": row.created_at,
        "created_at": row.created_at,
        "has_attachments": !row.attachments.is_empty(),
    })
}

fn mail_detail_json(row: &MailMessageRow) -> Value {
    let mut value = mail_summary_json(row);
    value["body_text"] = json!(row.body_text);
    value["body_html"] = Value::Null;
    value["attachments"] = Value::Array(
        row.attachments
            .iter()
            .map(|a| json!({ "name": a.name, "size": a.size }))
            .collect(),
    );
    value["run_id"] = Value::Null;
    value["reply_to_id"] = match &row.in_reply_to {
        Some(v) => json!(v),
        None => Value::Null,
    };
    value
}

fn mail_list_messages(
    store: &RingStore,
    mail_cfg: &RingMailConfig,
    data_dir: &Path,
    caller: &Caller,
    folder: &str,
    q: &str,
    limit: usize,
) -> (StatusCode, Value) {
    if !matches!(folder, "inbox" | "sent") {
        return ring_error_pair(RingError::invalid_input(format!(
            "invalid folder '{folder}'"
        )));
    }
    let account = match store.get_mail_account(&caller.user_id) {
        Ok(a) => a.map(|row| mail_account_json(data_dir, &row)),
        Err(e) => return ring_error_pair(e),
    };
    if mail_cfg.reader == "none" {
        return (
            StatusCode::OK,
            json!({ "reader": mail_cfg.reader, "account": account, "messages": [] }),
        );
    }
    // `search_mail_messages` has no folder predicate: over-fetch newest
    // rows, then filter by folder here (owner scoping stays in the store).
    let rows = match store.search_mail_messages(&caller.user_id, q, None, None, 500) {
        Ok(r) => r,
        Err(e) => return ring_error_pair(e),
    };
    let limit = limit.clamp(1, 500);
    let messages: Vec<Value> = rows
        .into_iter()
        .filter(|r| r.folder == folder)
        .take(limit)
        .map(|r| mail_summary_json(&r))
        .collect();
    (
        StatusCode::OK,
        json!({ "reader": mail_cfg.reader, "account": account, "messages": messages }),
    )
}

fn mail_get_message(store: &RingStore, caller: &Caller, msg_id: &str) -> (StatusCode, Value) {
    match store.get_mail_message(&caller.user_id, msg_id) {
        Ok(row) => (StatusCode::OK, json!({ "message": mail_detail_json(&row) })),
        Err(e) => ring_error_pair(e),
    }
}

fn mail_mark_read(store: &RingStore, caller: &Caller, msg_id: &str) -> (StatusCode, Value) {
    match store.mark_mail_read(&caller.user_id, msg_id) {
        Ok(true) => (StatusCode::OK, json!({ "ok": true })),
        Ok(false) => ring_error_pair(RingError::not_found(
            "not_found",
            format!("mail message '{msg_id}' not found"),
        )),
        Err(e) => ring_error_pair(e),
    }
}

fn mail_list_accounts(
    store: &RingStore,
    data_dir: &Path,
    caller: &Caller,
) -> (StatusCode, Value) {
    let rows = if caller.is_admin() {
        match store.list_mail_accounts() {
            Ok(r) => r,
            Err(e) => return ring_error_pair(e),
        }
    } else {
        match store.get_mail_account(&caller.user_id) {
            Ok(Some(one)) => vec![one],
            Ok(None) => Vec::new(),
            Err(e) => return ring_error_pair(e),
        }
    };
    (
        StatusCode::OK,
        json!({
            "accounts": rows.iter().map(|r| mail_account_json(data_dir, r)).collect::<Vec<_>>()
        }),
    )
}

fn mail_upsert_account(
    store: &RingStore,
    data_dir: &Path,
    caller: &Caller,
    user_id: &str,
    body: &UpsertMailAccountBody,
) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    if user_id.trim().is_empty() {
        return ring_error_pair(RingError::invalid_input("user_id must not be empty"));
    }
    if let Err(e) = store.upsert_mail_account(
        user_id,
        &body.email_address,
        &body.display_name,
        &body.smtp_username,
        body.enabled,
    ) {
        return ring_error_pair(e);
    }
    if let Some(password) = body.password.as_deref().filter(|p| !p.is_empty()) {
        let path = default_user_mail_secret_path(data_dir, user_id);
        if let Err(e) = store_secret_scoped(&path, password, user_id) {
            tracing::error!("failed to seal mail password for {user_id}: {e}");
            return ring_error_pair(RingError::new("internal", "failed to seal password"));
        }
    }
    match store.get_mail_account(user_id) {
        Ok(Some(row)) => (
            StatusCode::OK,
            json!({ "account": mail_account_json(data_dir, &row) }),
        ),
        Ok(None) => ring_error_pair(RingError::not_found(
            "not_found",
            format!("mail account '{user_id}' not found"),
        )),
        Err(e) => ring_error_pair(e),
    }
}

fn mail_delete_account(store: &RingStore, caller: &Caller, user_id: &str) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    match store.delete_mail_account(user_id) {
        Ok(true) => (StatusCode::OK, json!({ "ok": true })),
        Ok(false) => ring_error_pair(RingError::not_found(
            "not_found",
            format!("mail account '{user_id}' not found"),
        )),
        Err(e) => ring_error_pair(e),
    }
}

fn parse_peer_base_url(base_url: &str) -> (String, u16, String) {
    let (scheme, rest) = match base_url.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => (String::new(), base_url),
    };
    let hostport = rest.split('/').next().unwrap_or(rest);
    let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
        match stripped.split_once(']') {
            Some((h, tail)) => (
                h.to_owned(),
                tail.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()),
            ),
            None => (hostport.to_owned(), None),
        }
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        match p.parse::<u16>() {
            Ok(port) => (h.to_owned(), Some(port)),
            Err(_) => (hostport.to_owned(), None),
        }
    } else {
        (hostport.to_owned(), None)
    };
    let default_port = if scheme == "http" { 80 } else { 443 };
    let tls_mode = match scheme.as_str() {
        "http" => "plain".to_owned(),
        _ => "tls".to_owned(),
    };
    (host, port.unwrap_or(default_port), tls_mode)
}

fn mail_peer_json(
    peer_id: &str,
    name: &str,
    base_url: &str,
    domain: &str,
    enabled: bool,
    created_at: &str,
) -> Value {
    let (host, port, tls_mode) = parse_peer_base_url(base_url);
    json!({
        "id": peer_id,
        "name": name,
        "host": host,
        "port": port,
        "tls_mode": tls_mode,
        "allowed_domains": if domain.is_empty() {
            Vec::<String>::new()
        } else {
            vec![domain.to_owned()]
        },
        "enabled": enabled,
        "created_at": if created_at.is_empty() {
            Value::Null
        } else {
            json!(created_at)
        },
    })
}

/// `(peer_id, name, base_url, domain, enabled, created_at)` merged over
/// config peers (store rows shadow config entries with the same id).
type MergedPeer = (String, String, String, String, bool, String);

fn merged_mail_peers(
    store: &RingStore,
    mail_cfg: &RingMailConfig,
) -> Result<Vec<MergedPeer>, RingError> {
    let mut by_id: std::collections::BTreeMap<String, (String, String, String, bool, String)> =
        std::collections::BTreeMap::new();
    for p in &mail_cfg.peers {
        by_id.insert(
            p.peer_id.clone(),
            (
                p.name.clone(),
                p.base_url.clone(),
                p.domain.clone(),
                p.enabled,
                String::new(),
            ),
        );
    }
    for row in store.list_mail_peers()? {
        by_id.insert(
            row.peer_id.clone(),
            (row.name, row.base_url, row.domain, row.enabled, row.created_at),
        );
    }
    Ok(by_id
        .into_iter()
        .map(|(id, (n, b, d, e, c))| (id, n, b, d, e, c))
        .collect())
}

fn mail_list_peers(
    store: &RingStore,
    mail_cfg: &RingMailConfig,
    caller: &Caller,
) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    match merged_mail_peers(store, mail_cfg) {
        Ok(peers) => (
            StatusCode::OK,
            json!({
                "peers": peers
                    .iter()
                    .map(|(id, n, b, d, e, c)| mail_peer_json(id, n, b, d, *e, c))
                    .collect::<Vec<_>>()
            }),
        ),
        Err(e) => ring_error_pair(e),
    }
}

fn peer_fingerprint(secret: &str) -> String {
    sovereign_agent::code_tools::sha256_hex(secret.as_bytes())[..16].to_owned()
}

fn mail_upsert_peer(
    store: &RingStore,
    data_dir: &Path,
    caller: &Caller,
    body: &UpsertPeerBody,
) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    let invalid = |m: String| ring_error_pair(RingError::invalid_input(m));
    let peer_id = body
        .peer_id
        .clone()
        .or_else(|| body.id.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("peer_{}", uuid::Uuid::new_v4().simple()));
    let name = body.name.clone().unwrap_or_default();
    if name.trim().is_empty() {
        return invalid("peer name must not be empty".to_owned());
    }
    let tls_mode = body.tls_mode.clone().unwrap_or_else(|| "tls".to_owned());
    let scheme = if tls_mode.eq_ignore_ascii_case("plain")
        || tls_mode.eq_ignore_ascii_case("http")
    {
        "http"
    } else {
        "https"
    };
    let (base_url, host_for_cidr) = match body
        .base_url
        .clone()
        .filter(|s| !s.trim().is_empty())
    {
        Some(url) => {
            let host = parse_peer_base_url(&url).0;
            (url, host)
        }
        None => {
            let host = body.host.clone().unwrap_or_default();
            if host.trim().is_empty() {
                return invalid("peer host must not be empty".to_owned());
            }
            let port = body.port.unwrap_or(if scheme == "http" { 80 } else { 443 });
            let host_disp = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            (format!("{scheme}://{host_disp}:{port}"), host)
        }
    };
    let (_, port, _) = parse_peer_base_url(&base_url);
    let cidr_text = match body.cidr.clone().filter(|s| !s.trim().is_empty()) {
        Some(c) => c,
        None => match host_for_cidr.parse::<std::net::IpAddr>() {
            Ok(ip) if ip.is_ipv4() => format!("{ip}/32"),
            Ok(ip) => format!("{ip}/128"),
            Err(_) => {
                return invalid("peer cidr is required for non-IP hosts".to_owned());
            }
        },
    };
    let cidr = match IpCidr::parse(&cidr_text) {
        Ok(c) => c,
        Err(e) => return invalid(format!("invalid peer cidr: {e}")),
    };
    if sovereign_netmon::LanMailTarget::parse(&cidr.to_cidr_string(), vec![port]).is_err() {
        return invalid("peer cidr must be a loopback/RFC1918/ULA network".to_owned());
    }
    let domain = body
        .domain
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            body.allowed_domains
                .as_ref()
                .and_then(|d| d.first().cloned())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();
    if domain.is_empty() {
        return invalid("peer domain is required".to_owned());
    }
    let row = MailPeerRow {
        peer_id: peer_id.clone(),
        name,
        base_url,
        cidr: cidr.to_cidr_string(),
        ca_pem_path: body
            .ca_pem_path
            .clone()
            .or_else(|| body.ca_cert_path.clone())
            .unwrap_or_default(),
        tls_fingerprint: body.tls_fingerprint.clone().unwrap_or_default(),
        domain,
        enabled: body.enabled.unwrap_or(true),
        created_at: now_utc_rfc3339(),
    };
    if let Err(e) = store.upsert_mail_peer(&row) {
        return ring_error_pair(e);
    }
    // Secret handling: an explicit secret wins; `generate_key` /
    // `return_key` asks us to mint one. Returned exactly once, only on
    // generation; an operator-supplied secret is never echoed back.
    let explicit_secret = body
        .secret
        .clone()
        .or_else(|| body.shared_key.clone())
        .or_else(|| body.key.clone())
        .filter(|s| !s.is_empty());
    let want_generate = body.generate_key == Some(true) || body.return_key == Some(true);
    let scope = format!("peer:{peer_id}");
    let seal = |secret: &str| -> Result<(), RingError> {
        store_secret_scoped(
            &default_user_mail_secret_path(data_dir, &scope),
            secret,
            &scope,
        )
        .map_err(|e| RingError::new("internal", format!("failed to seal peer secret: {e}")))
    };
    let mut extra = serde_json::Map::new();
    match explicit_secret {
        Some(secret) => {
            if let Err(e) = seal(&secret) {
                return ring_error_pair(e);
            }
            extra.insert("key_id".into(), json!(peer_id));
            extra.insert("fingerprint".into(), json!(peer_fingerprint(&secret)));
        }
        None if want_generate => {
            let secret_hex = hex::encode(rand::random::<[u8; 32]>());
            if let Err(e) = seal(&secret_hex) {
                return ring_error_pair(e);
            }
            extra.insert("key_id".into(), json!(peer_id));
            extra.insert("fingerprint".into(), json!(peer_fingerprint(&secret_hex)));
            extra.insert("secret".into(), json!(secret_hex));
        }
        None => {}
    }
    let mut peer_json = mail_peer_json(
        &row.peer_id,
        &row.name,
        &row.base_url,
        &row.domain,
        row.enabled,
        &row.created_at,
    );
    if let Value::Object(map) = &mut peer_json {
        map.extend(extra);
    }
    (StatusCode::OK, json!({ "peer": peer_json }))
}

fn mail_delete_peer(store: &RingStore, caller: &Caller, peer_id: &str) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    match store.delete_mail_peer(peer_id) {
        Ok(true) => (StatusCode::OK, json!({ "ok": true })),
        Ok(false) => ring_error_pair(RingError::not_found(
            "not_found",
            format!("mail peer '{peer_id}' not found"),
        )),
        Err(e) => ring_error_pair(e),
    }
}

async fn mail_test_endpoint(
    mail_cfg: &RingMailConfig,
    caller: &Caller,
    host: Option<String>,
    port: Option<u16>,
) -> (StatusCode, Value) {
    if !caller.is_admin() {
        return admin_only_pair();
    }
    let host = host
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| mail_cfg.smtp_host.clone());
    let port = port.unwrap_or(mail_cfg.smtp_port);
    if port == 0 {
        return ring_error_pair(RingError::invalid_input("port must not be 0"));
    }
    match probe_mail_endpoint(mail_cfg, &host, port).await {
        Ok(_) => (StatusCode::OK, json!({ "ok": true, "message": "reachable" })),
        Err(_) => (
            StatusCode::OK,
            json!({ "ok": false, "message": "mail_unavailable" }),
        ),
    }
}

fn contact_patch(
    store: &RingStore,
    user_id: &str,
    id: i64,
    body: &PatchContactBody,
    allowed_domains: &[String],
) -> (StatusCode, Value) {
    let not_found = || {
        ring_error_pair(RingError::not_found(
            "not_found",
            format!("contact '{id}' not found"),
        ))
    };
    let existing = match store.list_contacts(user_id) {
        Ok(rows) => rows.into_iter().find(|r| r.id == id),
        Err(e) => return ring_error_pair(e),
    };
    let Some(existing) = existing else {
        return not_found();
    };
    let name = body.name.clone().unwrap_or(existing.name.clone());
    if name.trim().is_empty() {
        return ring_error_pair(RingError::invalid_input(
            "contact name must not be empty",
        ));
    }
    // Only a changed email is re-validated (existing rows predate the
    // allow-list in legacy configs and must stay patchable).
    let email = match &body.email {
        Some(raw) => match validate_contact_email(raw, allowed_domains) {
            Ok(e) => e,
            Err(e) => return ring_error_pair(e),
        },
        None => existing.email.clone(),
    };
    let role = body.role.clone().unwrap_or(existing.role.clone());
    let aliases = body.aliases.clone().unwrap_or(existing.aliases.clone());
    match store.update_contact(user_id, id, &name, &email, &role, &aliases) {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(e) => return ring_error_pair(e),
    }
    match store.list_contacts(user_id) {
        Ok(rows) => match rows.into_iter().find(|r| r.id == id) {
            Some(row) => (StatusCode::OK, json!({ "contact": row })),
            None => not_found(),
        },
        Err(e) => ring_error_pair(e),
    }
}

async fn patch_contact_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(id): AxumPath<i64>,
    body: Result<Json<PatchContactBody>, JsonRejection>,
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
    let (status, value) = contact_patch(
        &ring.store,
        &caller.user_id,
        id,
        &body,
        &state.config.ring.mail.allowed_recipient_domains,
    );
    (status, Json(value)).into_response()
}

async fn get_mail_messages(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<MailListQuery>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let folder = q.folder.as_deref().unwrap_or("inbox");
    let (status, value) = mail_list_messages(
        &ring.store,
        &state.config.ring.mail,
        &state.config.data_dir,
        &caller,
        folder,
        q.q.as_deref().unwrap_or(""),
        q.limit.unwrap_or(50),
    );
    (status, Json(value)).into_response()
}

async fn get_mail_message_detail(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(msg_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_get_message(&ring.store, &caller, &msg_id);
    (status, Json(value)).into_response()
}

async fn post_mail_read(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(msg_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_mark_read(&ring.store, &caller, &msg_id);
    (status, Json(value)).into_response()
}

async fn get_mail_accounts(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_list_accounts(&ring.store, &state.config.data_dir, &caller);
    (status, Json(value)).into_response()
}

async fn put_mail_account(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(user_id): AxumPath<String>,
    body: Result<Json<UpsertMailAccountBody>, JsonRejection>,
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
    let (status, value) =
        mail_upsert_account(&ring.store, &state.config.data_dir, &caller, &user_id, &body);
    (status, Json(value)).into_response()
}

async fn delete_mail_account_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(user_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_delete_account(&ring.store, &caller, &user_id);
    (status, Json(value)).into_response()
}

async fn get_mail_peers(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_list_peers(&ring.store, &state.config.ring.mail, &caller);
    (status, Json(value)).into_response()
}

async fn post_mail_peer(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    body: Result<Json<UpsertPeerBody>, JsonRejection>,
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
    let (status, value) =
        mail_upsert_peer(&ring.store, &state.config.data_dir, &caller, &body);
    (status, Json(value)).into_response()
}

async fn delete_mail_peer_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    AxumPath(peer_id): AxumPath<String>,
) -> Response {
    let ring = match require_ring(&state) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let (status, value) = mail_delete_peer(&ring.store, &caller, &peer_id);
    (status, Json(value)).into_response()
}

async fn post_mail_test(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    body: Result<Json<MailTestBody>, JsonRejection>,
) -> Response {
    if let Err(resp) = require_ring(&state) {
        return *resp;
    }
    let body = match body {
        Ok(Json(v)) => v,
        Err(e) => {
            return ring_err_response(RingError::invalid_input(format!("invalid json body: {e}")));
        }
    };
    let (status, value) =
        mail_test_endpoint(&state.config.ring.mail, &caller, body.host, body.port).await;
    (status, Json(value)).into_response()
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
    if is_strict {
        // Strict email drafts: only the draft owner may resolve them — the
        // admin bypass above deliberately does not apply to mailbox sends.
        if item.user_id != caller.user_id {
            return ring_err_response(RingError::policy_denied(
                "email draft belongs to another user",
            ));
        }
        if matches!(action, "approve_once" | "approve_always") {
            // Server-derived From must still resolve for the owner before
            // the send is released (approval edits cannot change From).
            if let Err(e) = ring.store.derive_from_address(
                &item.user_id,
                None,
                &state.config.ring.mail.from_address,
            ) {
                return ring_err_response(e);
            }
        }
    }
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
    let answered_by = events
        .iter()
        .rfind(|e| e.event == "reply")
        .map(|e| e.data["bot_id"].clone());
    json!({
        "run_id": row.run_id,
        "bot_id": answered_by,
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

#[cfg(test)]
mod w2_mail_api_tests {
    use super::*;
    use crate::config::RingMailConfig;
    use sovereign_agent::ring::{MailMessageRow, MailPeerRow, RingStore};
    use sovereign_safety::default_user_mail_secret_path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn caller(id: &str, admin: bool) -> Caller {
        Caller::new(
            id,
            vec![if admin { "admin" } else { "member" }.to_owned()],
            vec![],
        )
    }

    fn mail_cfg(reader: &str) -> RingMailConfig {
        use crate::config::IpCidr;
        RingMailConfig {
            enabled: true,
            smtp_host: "127.0.0.1".to_owned(),
            smtp_port: 587,
            smtp_tls: "starttls".to_owned(),
            smtp_username: String::new(),
            from_address: "daemon@maos.local".to_owned(),
            allowed_recipient_domains: vec!["maos.local".to_owned()],
            allowed_host_cidrs: vec![IpCidr::parse("127.0.0.0/8").unwrap()],
            ca_cert_path: None,
            relay_enabled: true,
            peers: vec![],
            local_domains: vec!["maos.local".to_owned()],
            max_recipients: 10,
            max_attachments: 0,
            max_attachment_mb: 0,
            send_delay_secs: 0,
            reader: reader.to_owned(),
            mailpit_api: String::new(),
            demo_server: None,
        }
    }

    fn store_with_accounts(tag: &str) -> (std::path::PathBuf, RingStore) {
        let dir = std::env::temp_dir().join(format!(
            "maos_w2_{tag}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = RingStore::open(dir.join("ring.sqlite")).unwrap();
        store
            .upsert_mail_account("usr_alice", "alice@maos.local", "Alice", "alice", true)
            .unwrap();
        store
            .upsert_mail_account("usr_bob", "bob@maos.local", "Bob", "bob", true)
            .unwrap();
        (dir, store)
    }

    fn msg(id: &str, owner: &str, folder: &str, subject: &str, body: &str) -> MailMessageRow {
        MailMessageRow {
            msg_id: id.to_owned(),
            owner_user_id: owner.to_owned(),
            folder: folder.to_owned(),
            from_addr: "sender@maos.local".to_owned(),
            from_user_id: None,
            to: vec!["rcpt@maos.local".to_owned()],
            cc: vec![],
            subject: subject.to_owned(),
            body_text: body.to_owned(),
            attachments: vec![],
            in_reply_to: None,
            message_id: format!("<{id}@maos.local>"),
            source: "local".to_owned(),
            is_read: false,
            created_at: "2026-12-18T10:00:00Z".to_owned(),
        }
    }

    #[test]
    fn w2_err_response_maps_mail_codes() {
        assert_eq!(
            ring_err_response(RingError::new("mail_policy", "x")).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ring_err_response(RingError::new("mail_not_found", "x")).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ring_err_response(RingError::not_found("not_found", "x")).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn w2_get_message_cross_user_404_and_admin_no_bypass() {
        let (dir, store) = store_with_accounts("get404");
        store
            .put_mail_message(&msg("lm_bob_1", "usr_bob", "inbox", "For Bob", "secret-bob"))
            .unwrap();
        let (status, _) = mail_get_message(&store, &caller("usr_alice", false), "lm_bob_1");
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Admin gets NO body access to another user's mailbox either.
        let (status, _) = mail_get_message(&store, &caller("usr_root", true), "lm_bob_1");
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, value) = mail_get_message(&store, &caller("usr_bob", false), "lm_bob_1");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["message"]["id"], json!("lm_bob_1"));
        assert_eq!(value["message"]["body_text"], json!("secret-bob"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_mark_read_owner_only() {
        let (dir, store) = store_with_accounts("read");
        store
            .put_mail_message(&msg("lm_bob_2", "usr_bob", "inbox", "Unread", "body"))
            .unwrap();
        let (status, _) = mail_mark_read(&store, &caller("usr_alice", false), "lm_bob_2");
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = mail_mark_read(&store, &caller("usr_root", true), "lm_bob_2");
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, value) = mail_mark_read(&store, &caller("usr_bob", false), "lm_bob_2");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["ok"], json!(true));
        assert!(store.get_mail_message("usr_bob", "lm_bob_2").unwrap().is_read);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_list_messages_folder_reader_and_scope() {
        let (dir, store) = store_with_accounts("list");
        store
            .put_mail_message(&msg("lm_a_in", "usr_alice", "inbox", "Report one", "b1"))
            .unwrap();
        store
            .put_mail_message(&msg("lm_a_sent", "usr_alice", "sent", "Report two", "b2"))
            .unwrap();
        store
            .put_mail_message(&msg("lm_b_in", "usr_bob", "inbox", "Report three", "b3"))
            .unwrap();
        let alice = caller("usr_alice", false);
        let cfg = mail_cfg("local");
        let (status, value) = mail_list_messages(
            &store,
            &cfg,
            &dir,
            &alice,
            "inbox",
            "Report",
            50,
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["reader"], json!("local"));
        assert_eq!(value["account"]["email_address"], json!("alice@maos.local"));
        let ids: Vec<&str> = value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["lm_a_in"]);
        let (status, value) =
            mail_list_messages(&store, &cfg, &dir, &alice, "sent", "", 50);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["messages"][0]["id"], json!("lm_a_sent"));
        let (status, _) = mail_list_messages(&store, &cfg, &dir, &alice, "all", "", 50);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // reader=none surfaces an empty mailbox, never other users' rows.
        let cfg_none = mail_cfg("none");
        let (status, value) =
            mail_list_messages(&store, &cfg_none, &dir, &alice, "inbox", "", 50);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["messages"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_accounts_admin_gates_and_password_seal() {
        let (dir, store) = store_with_accounts("accounts");
        let alice = caller("usr_alice", false);
        let admin = caller("usr_root", true);
        let body = UpsertMailAccountBody {
            email_address: "bob@maos.local".to_owned(),
            display_name: "Bob".to_owned(),
            smtp_username: "bob".to_owned(),
            enabled: true,
            password: Some("s3cret-bob-pw".to_owned()),
        };
        let (status, _) = mail_upsert_account(&store, &dir, &alice, "usr_bob", &body);
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, value) = mail_upsert_account(&store, &dir, &admin, "usr_bob", &body);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["account"]["has_password"], json!(true));
        assert!(!value.to_string().contains("s3cret-bob-pw"));
        assert!(default_user_mail_secret_path(&dir, "usr_bob").exists());
        // Non-admin list is strictly the caller's own account.
        let (status, value) = mail_list_accounts(&store, &dir, &alice);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(value["accounts"][0]["user_id"], json!("usr_alice"));
        let (status, value) = mail_list_accounts(&store, &dir, &admin);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["accounts"].as_array().unwrap().len(), 2);
        // Delete gates.
        let (status, _) = mail_delete_account(&store, &alice, "usr_bob");
        assert_eq!(status, StatusCode::FORBIDDEN);
        let bad = UpsertMailAccountBody {
            email_address: "not-an-email".to_owned(),
            ..body.clone()
        };
        let (status, _) = mail_upsert_account(&store, &dir, &admin, "usr_bob", &bad);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, value) = mail_delete_account(&store, &admin, "usr_bob");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["ok"], json!(true));
        assert!(store.get_mail_account("usr_bob").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_peers_admin_gates_and_crud() {
        let (dir, store) = store_with_accounts("peers");
        let alice = caller("usr_alice", false);
        let admin = caller("usr_root", true);
        let cfg = mail_cfg("local");
        let create = UpsertPeerBody {
            name: Some("Branch".to_owned()),
            host: Some("192.168.1.9".to_owned()),
            port: Some(7341),
            tls_mode: Some("tls".to_owned()),
            allowed_domains: Some(vec!["branch.local".to_owned()]),
            enabled: Some(true),
            ..Default::default()
        };
        let (status, _) = mail_upsert_peer(&store, &dir, &alice, &create);
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = mail_list_peers(&store, &cfg, &alice);
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, value) = mail_upsert_peer(&store, &dir, &admin, &create);
        assert_eq!(status, StatusCode::OK);
        let peer = &value["peer"];
        let peer_id = peer["id"].as_str().unwrap().to_owned();
        assert!(peer_id.starts_with("peer_"));
        assert_eq!(peer["host"], json!("192.168.1.9"));
        assert_eq!(peer["port"], json!(7341));
        assert_eq!(peer["tls_mode"], json!("tls"));
        assert_eq!(peer["allowed_domains"], json!(["branch.local"]));
        let (status, value) = mail_list_peers(&store, &cfg, &admin);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["peers"].as_array().unwrap().len(), 1);
        assert_eq!(value["peers"][0]["id"], json!(peer_id.clone()));
        // Key generation seals a secret and returns it exactly once.
        let gen = UpsertPeerBody {
            name: Some("Gen".to_owned()),
            host: Some("10.0.0.5".to_owned()),
            port: Some(8443),
            tls_mode: Some("tls".to_owned()),
            allowed_domains: Some(vec!["gen.local".to_owned()]),
            generate_key: Some(true),
            ..Default::default()
        };
        let (status, value) = mail_upsert_peer(&store, &dir, &admin, &gen);
        assert_eq!(status, StatusCode::OK);
        let gen_id = value["peer"]["id"].as_str().unwrap().to_owned();
        let secret = value["peer"]["secret"].as_str().unwrap().to_owned();
        assert_eq!(secret.len(), 64);
        assert!(value["peer"]["fingerprint"].as_str().is_some());
        assert!(default_user_mail_secret_path(&dir, &format!("peer:{gen_id}")).exists());
        // A DNS host with no derivable CIDR/domain fails closed.
        let bad = UpsertPeerBody {
            name: Some("Bad".to_owned()),
            host: Some("example.com".to_owned()),
            port: Some(443),
            ..Default::default()
        };
        let (status, _) = mail_upsert_peer(&store, &dir, &admin, &bad);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // Delete: ok once, then 404.
        let (status, _) = mail_delete_peer(&store, &alice, &peer_id);
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = mail_delete_peer(&store, &admin, &peer_id);
        assert_eq!(status, StatusCode::OK);
        let (status, _) = mail_delete_peer(&store, &admin, &peer_id);
        assert_eq!(status, StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_store_helpers_roundtrip() {
        let (dir, store) = store_with_accounts("storehelpers");
        let accounts = store.list_mail_accounts().unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(store.delete_mail_account("usr_bob").unwrap());
        assert!(!store.delete_mail_account("usr_bob").unwrap());
        assert_eq!(store.list_mail_accounts().unwrap().len(), 1);
        store
            .upsert_mail_peer(&MailPeerRow {
                peer_id: "peer_x".to_owned(),
                name: "X".to_owned(),
                base_url: "https://10.0.0.2:7341".to_owned(),
                cidr: "10.0.0.0/24".to_owned(),
                ca_pem_path: String::new(),
                tls_fingerprint: String::new(),
                domain: "x.local".to_owned(),
                enabled: true,
                created_at: "2026-12-18T10:00:00Z".to_owned(),
            })
            .unwrap();
        assert_eq!(store.list_mail_peers().unwrap().len(), 1);
        assert!(store.delete_mail_peer("peer_x").unwrap());
        assert!(!store.delete_mail_peer("peer_x").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w2_contact_patch_owner_scoped() {
        let (dir, store) = store_with_accounts("contactpatch");
        let id = store
            .upsert_contact(
                "usr_alice",
                "Carol",
                "carol@maos.local",
                "client",
                "carol,c",
                "manual",
            )
            .unwrap();
        let patch = PatchContactBody {
            name: None,
            email: None,
            role: Some("partner".to_owned()),
            aliases: None,
        };
        let (status, value) = contact_patch(
            &store,
            "usr_alice",
            id,
            &patch,
            &["maos.local".to_owned()],
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["contact"]["role"], json!("partner"));
        assert_eq!(value["contact"]["email"], json!("carol@maos.local"));
        let (status, _) = contact_patch(
            &store,
            "usr_bob",
            id,
            &patch,
            &["maos.local".to_owned()],
        );
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = contact_patch(
            &store,
            "usr_alice",
            999_999,
            &patch,
            &["maos.local".to_owned()],
        );
        assert_eq!(status, StatusCode::NOT_FOUND);
        let evil = PatchContactBody {
            email: Some("mallory@evil.example".to_owned()),
            ..patch.clone()
        };
        let (status, _) = contact_patch(
            &store,
            "usr_alice",
            id,
            &evil,
            &["maos.local".to_owned()],
        );
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn w2_mail_test_admin_gate() {
        let cfg = mail_cfg("local");
        let alice = caller("usr_alice", false);
        let admin = caller("usr_root", true);
        let (status, _) =
            mail_test_endpoint(&cfg, &alice, Some("127.0.0.1".to_owned()), Some(1)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, value) =
            mail_test_endpoint(&cfg, &admin, Some("127.0.0.1".to_owned()), Some(1)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["message"], json!("mail_unavailable"));
        // Outside the allow-list: generic failure, no connection attempted.
        let (status, value) =
            mail_test_endpoint(&cfg, &admin, Some("8.8.8.8".to_owned()), Some(587)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["ok"], json!(false));
    }
}
