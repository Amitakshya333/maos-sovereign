//! HTTP & SSE router for MAOS Dive (`/api/dive/*`, `CONTRACTS.md` §3–4).
//!
//! Ownership note (`CONTRACTS.md` §7): Gate (DV-04) owns `dive_auth.rs`
//! (`require_dive_owner`). When mounted into `server.rs`, layer
//! `dive_auth::require_dive_owner` on top of this router; the handlers here also
//! enforce a fail-closed loopback + admin `Caller` check.

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sovereign_agent::dive::events::DiveSseEvent;
use sovereign_kb::vault::Caller;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use uuid::Uuid;

const EVENT_RING_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub struct SequencedDiveEvent {
    pub seq: u64,
    pub event: DiveSseEvent,
}

#[derive(Default)]
struct ActiveRunState {
    run_id: String,
    cancel: Arc<AtomicBool>,
}

/// Shared runtime backing `/api/dive/*` routes and SSE fan-out.
#[derive(Clone)]
pub struct DiveApiState {
    tx: broadcast::Sender<SequencedDiveEvent>,
    seq: Arc<AtomicU64>,
    ring: Arc<Mutex<VecDeque<SequencedDiveEvent>>>,
    active_run: Arc<Mutex<Option<ActiveRunState>>>,
}

impl Default for DiveApiState {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            tx,
            seq: Arc::new(AtomicU64::new(0)),
            ring: Arc::new(Mutex::new(VecDeque::new())),
            active_run: Arc::new(Mutex::new(None)),
        }
    }
}

impl DiveApiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, event: DiveSseEvent) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let item = SequencedDiveEvent { seq, event };
        {
            let mut ring = self.ring.lock().unwrap();
            ring.push_back(item.clone());
            while ring.len() > EVENT_RING_CAPACITY {
                ring.pop_front();
            }
        }
        let _ = self.tx.send(item);
        seq
    }

    pub fn active_run_id(&self) -> Option<String> {
        self.active_run
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.run_id.clone())
    }

    pub fn replay_after(&self, last_id: u64) -> Vec<SequencedDiveEvent> {
        self.ring
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.seq > last_id)
            .cloned()
            .collect()
    }
}

#[derive(Debug, Deserialize)]
pub struct StartDiveRunRequest {
    pub task: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub target_app: Option<String>,
    #[serde(default)]
    pub target_hwnd: Option<usize>,
    #[serde(default = "default_source")]
    pub source: String,
}

fn default_mode() -> String {
    "dry_run".into()
}

fn default_source() -> String {
    "text".into()
}

#[derive(Debug, Serialize)]
pub struct StartDiveRunResponse {
    pub run_id: String,
    pub state: String,
    pub lease_id: String,
    pub lease_expires_at: String,
    pub approval_id: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct StopDiveRunRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

fn err_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": { "code": code, "message": message }
        })),
    )
        .into_response()
}

struct PeerAndCaller {
    peer: Option<SocketAddr>,
    caller: Option<Caller>,
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for PeerAndCaller {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        let caller = parts.extensions.get::<Caller>().cloned();
        Ok(Self { peer, caller })
    }
}

fn check_loopback_and_owner(ctx: &PeerAndCaller) -> Option<Response> {
    if let Some(addr) = ctx.peer {
        if !addr.ip().is_loopback() {
            return Some(err_response(
                StatusCode::FORBIDDEN,
                "loopback_only",
                "Dive endpoints are restricted to loopback connections.",
            ));
        }
    }
    match &ctx.caller {
        Some(c) if c.is_admin() => None,
        _ => Some(err_response(
            StatusCode::FORBIDDEN,
            "owner_only",
            "Dive endpoints require the local workstation owner.",
        )),
    }
}

pub fn router(state: DiveApiState) -> Router {
    Router::new()
        .route("/api/dive/runs", post(post_dive_runs))
        .route("/api/dive/runs/{id}/stop", post(post_dive_stop))
        .route("/api/dive/voice/start", post(post_voice_start))
        .route("/api/dive/voice/stop", post(post_voice_stop))
        .route("/api/dive/events", get(get_dive_events))
        .with_state(state)
}

fn unix_rfc3339_plus(offset_secs: u64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_add(offset_secs))
        .unwrap_or(offset_secs);
    // Civil date conversion (Howard Hinnant's algorithm, pure std).
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

async fn post_dive_runs(
    State(state): State<DiveApiState>,
    ctx: PeerAndCaller,
    Json(body): Json<StartDiveRunRequest>,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    if body.task.trim().is_empty() {
        return err_response(
            StatusCode::BAD_REQUEST,
            "empty_task",
            "Task must not be empty.",
        );
    }
    if !matches!(body.mode.as_str(), "dry_run" | "background" | "drive") {
        return err_response(
            StatusCode::BAD_REQUEST,
            "invalid_mode",
            "Mode must be dry_run, background, or drive.",
        );
    }

    let mut active = state.active_run.lock().unwrap();
    if active.is_some() {
        return err_response(
            StatusCode::CONFLICT,
            "run_active",
            "A Dive run is already active.",
        );
    }

    let run_id = format!("dv_{}", Uuid::new_v4().simple());
    let lease_id = format!("ls_{}", Uuid::new_v4().simple());
    let lease_expires_at = unix_rfc3339_plus(600);
    *active = Some(ActiveRunState {
        run_id: run_id.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
    });
    drop(active);

    state.publish(DiveSseEvent::DiveState(
        sovereign_agent::dive::DiveStateEvent {
            run_id: Some(run_id.clone()),
            state: "thinking".into(),
            mode: body.mode,
            target_app: body.target_app,
            turn: 0,
            max_turns: 8,
            lease_expires_at: Some(lease_expires_at.clone()),
            reason: None,
            ts: unix_rfc3339_plus(0),
        },
    ));

    (
        StatusCode::CREATED,
        Json(StartDiveRunResponse {
            run_id,
            state: "thinking".into(),
            lease_id,
            lease_expires_at,
            approval_id: None,
        }),
    )
        .into_response()
}

async fn post_dive_stop(
    State(state): State<DiveApiState>,
    ctx: PeerAndCaller,
    Path(id): Path<String>,
    body: Option<Json<StopDiveRunRequest>>,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    let mut active = state.active_run.lock().unwrap();
    let Some(cur) = active.as_ref() else {
        return err_response(StatusCode::NOT_FOUND, "run_not_found", "Unknown Dive run.");
    };
    if cur.run_id != id {
        return err_response(StatusCode::NOT_FOUND, "run_not_found", "Unknown Dive run.");
    }
    cur.cancel.store(true, Ordering::Relaxed);
    let _reason = body.and_then(|b| b.0.reason);
    *active = None;
    drop(active);

    state.publish(DiveSseEvent::DiveState(
        sovereign_agent::dive::DiveStateEvent {
            run_id: Some(id.clone()),
            state: "stopped".into(),
            mode: "dry_run".into(),
            target_app: None,
            turn: 0,
            max_turns: 8,
            lease_expires_at: None,
            reason: Some("Stopped by owner".into()),
            ts: unix_rfc3339_plus(0),
        },
    ));

    (
        StatusCode::OK,
        Json(json!({
            "run_id": id,
            "stopped": true,
            "released_keys": []
        })),
    )
        .into_response()
}

async fn post_voice_start(ctx: PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    err_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "voice_unavailable",
        "Voice capture (DV-06) is not yet enabled on this build.",
    )
}

async fn post_voice_stop(ctx: PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    err_response(
        StatusCode::NOT_FOUND,
        "no_active_voice",
        "No active voice capture session.",
    )
}

async fn get_dive_events(
    State(state): State<DiveApiState>,
    ctx: PeerAndCaller,
    headers: HeaderMap,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    let last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let replay = state.replay_after(last_id);
    let rx = state.tx.subscribe();

    let replay_stream = stream::iter(replay.into_iter().map(|item| {
        Ok::<Event, Infallible>(
            Event::default()
                .id(item.seq.to_string())
                .event(item.event.event_name())
                .data(item.event.data_json().to_string()),
        )
    }));

    let live_stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(item) => {
                    let evt = Event::default()
                        .id(item.seq.to_string())
                        .event(item.event.event_name())
                        .data(item.event.data_json().to_string());
                    return Some((Ok::<Event, Infallible>(evt), rx));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let combined = futures_util::StreamExt::chain(replay_stream, live_stream);
    Sse::new(combined)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin_caller() -> Caller {
        Caller::workstation_admin()
    }

    fn non_admin_caller() -> Caller {
        Caller::new("u_guest", vec![], vec!["public".into()])
    }

    #[tokio::test]
    async fn rejects_non_loopback_and_non_admin_callers() {
        let lan_ctx = PeerAndCaller {
            peer: Some("192.168.1.50:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(admin_caller()),
        };
        let lo_user_ctx = PeerAndCaller {
            peer: Some("127.0.0.1:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(non_admin_caller()),
        };
        let state = DiveApiState::new();

        let r_lan = post_dive_runs(
            State(state.clone()),
            lan_ctx,
            Json(StartDiveRunRequest {
                task: "test".into(),
                mode: "dry_run".into(),
                target_app: None,
                target_hwnd: None,
                source: "text".into(),
            }),
        )
        .await;
        assert_eq!(r_lan.status(), StatusCode::FORBIDDEN);

        let r_user = post_dive_runs(
            State(state),
            lo_user_ctx,
            Json(StartDiveRunRequest {
                task: "test".into(),
                mode: "dry_run".into(),
                target_app: None,
                target_hwnd: None,
                source: "text".into(),
            }),
        )
        .await;
        assert_eq!(r_user.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn lifecycle_create_conflict_stop_and_event_replay() {
        let lo_ctx = || PeerAndCaller {
            peer: Some("127.0.0.1:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(admin_caller()),
        };
        let state = DiveApiState::new();

        let created = post_dive_runs(
            State(state.clone()),
            lo_ctx(),
            Json(StartDiveRunRequest {
                task: "scroll down".into(),
                mode: "dry_run".into(),
                target_app: Some("Notepad".into()),
                target_hwnd: None,
                source: "text".into(),
            }),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let run_id = state.active_run_id().expect("active run id");

        let conflict = post_dive_runs(
            State(state.clone()),
            lo_ctx(),
            Json(StartDiveRunRequest {
                task: "another".into(),
                mode: "dry_run".into(),
                target_app: None,
                target_hwnd: None,
                source: "text".into(),
            }),
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let stopped = post_dive_stop(State(state.clone()), lo_ctx(), Path(run_id), None).await;
        assert_eq!(stopped.status(), StatusCode::OK);
        assert!(state.active_run_id().is_none());
        assert_eq!(state.replay_after(0).len(), 2);
        assert_eq!(state.replay_after(1).len(), 1);
    }
}
