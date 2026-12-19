//! HTTP & SSE router for MAOS Dive (`/api/dive/*`, `CONTRACTS.md` §3–4).
//!
//! Ownership note (`CONTRACTS.md` §7): Gate (DV-04) owns `dive_auth.rs`
//! (`require_dive_owner`), layered onto this router in [`router`]. Handlers
//! also enforce a fail-closed loopback + admin `Caller` check
//! (`check_loopback_and_owner`) as defense-in-depth; the middleware is
//! authoritative (workstation-admin equality + loopback peer).
//!
//! Real runs spawn `sovereign_agent::dive::engine::run_dive` with a lazily
//! built `WinDesktop`, `SovereignDiveVlm`, and a per-run `SovereignDivePolicy`.
//! The 201 response carries the **real** lease from `grant_run`, relayed via
//! a oneshot captured by [`GrantCapturePolicy`] (never placeholder values).

use axum::extract::{ConnectInfo, Extension, Path};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sovereign_agent::dive::engine::{run_dive, DiveLoopConfig, DiveVlm};
use sovereign_agent::dive::events::DiveSseEvent;
use sovereign_agent::dive::seam::{DivePolicy, GateVerdict, Lease, PolicyError, RunRequest};
use sovereign_agent::dive::policy::SovereignDivePolicy;
use sovereign_agent::dive::vlm::SovereignDiveVlm;
use sovereign_agent::{ApprovalHub, CancelSignal};
use sovereign_dive::{AxElement, Desktop, DiveResult, Mode, Observation, Target};
use sovereign_kb::vault::Caller;
use sovereign_safety::audit::AuditLog;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use crate::config::{DiveConfig, VoiceConfig};
use crate::server::AppState;
use crate::voice::{CpalAudioCapture, DiveCaptionEvent as VoiceCaptionEvent, PushToTalkVoice};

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
    cancel_signal: Option<CancelSignal>,
}

/// Shared SSE fan-out backing `/api/dive/*` routes.
#[derive(Clone)]
pub struct DiveApiState {
    tx: broadcast::Sender<SequencedDiveEvent>,
    seq: Arc<std::sync::atomic::AtomicU64>,
    ring: Arc<Mutex<VecDeque<SequencedDiveEvent>>>,
    active_run: Arc<Mutex<Option<ActiveRunState>>>,
}

impl Default for DiveApiState {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            tx,
            seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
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

/// Forwarding [`DivePolicy`] that relays the engine's `grant_run` outcome to
/// the HTTP handler through a oneshot, so `POST /api/dive/runs` can return
/// the real lease (or the real denial) instead of placeholders.
struct GrantCapturePolicy {
    inner: Arc<dyn DivePolicy>,
    tx: Mutex<Option<oneshot::Sender<Result<Lease, PolicyError>>>>,
}

#[async_trait::async_trait]
impl DivePolicy for GrantCapturePolicy {
    async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
        let res = self.inner.grant_run(req).await;
        if let Ok(mut slot) = self.tx.lock() {
            if let Some(tx) = slot.take() {
                let _ = tx.send(res.clone());
            }
        }
        res
    }

    fn lease_alive(&self, lease: &Lease) -> bool {
        self.inner.lease_alive(lease)
    }

    fn assess(&self, cmd: &sovereign_dive::Command, target: Option<&AxElement>, obs: &Observation) -> GateVerdict {
        self.inner.assess(cmd, target, obs)
    }

    async fn confirm_action(&self, lease: &Lease, cmd: &sovereign_dive::Command, reason: &str) -> bool {
        self.inner.confirm_action(lease, cmd, reason).await
    }

    fn revoke(&self, lease: &Lease, reason: sovereign_agent::dive::seam::RevokeReason) {
        self.inner.revoke(lease, reason)
    }
}

/// Live Dive runtime: SSE state + lazily-built desktop + VLM + voice + per-run policy factory inputs.
pub struct DiveRuntime {
    pub api: DiveApiState,
    dive_cfg: DiveConfig,
    hub: Arc<ApprovalHub>,
    audit: Option<Arc<AuditLog>>,
    vlm: Option<Arc<dyn DiveVlm>>,
    voice: Option<Arc<PushToTalkVoice>>,
    desktop: Mutex<Option<DiveResult<Arc<dyn Desktop>>>>,
    /// Live WinDesktop handle for stop-time key release (set on lazy build).
    #[cfg(windows)]
    win_desktop: OnceLock<Option<Arc<sovereign_dive::win::desktop::WinDesktop>>>,
    /// Test seam: when set, used instead of constructing `SovereignDivePolicy`.
    policy_override: Option<Arc<dyn DivePolicy>>,
    /// Test seam: pre-resolved target (prod: `None`, real resolution).
    #[cfg(test)]
    test_target: Option<(Target, String)>,
}

impl DiveRuntime {
    pub fn build(
        dive_cfg: &DiveConfig,
        voice_cfg: &VoiceConfig,
        gpu: Option<Arc<sovereign_llm::GpuCoordinator>>,
        hub: Arc<ApprovalHub>,
        audit: Option<Arc<AuditLog>>,
    ) -> Self {
        let vlm: Option<Arc<dyn DiveVlm>> = gpu.map(|g| Arc::new(SovereignDiveVlm::new(g)) as Arc<dyn DiveVlm>);
        let voice = build_voice(voice_cfg);
        Self {
            api: DiveApiState::default(),
            dive_cfg: dive_cfg.clone(),
            hub,
            audit,
            vlm,
            voice,
            desktop: Mutex::new(None),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: None,
            #[cfg(test)]
            test_target: None,
        }
    }

    /// Lazily build the live desktop on first run (daemon boot must never
    /// fail on headless/no-hook boxes; the run fails closed with 503 instead).
    fn desktop(&self) -> DiveResult<Arc<dyn Desktop>> {
        #[cfg(windows)]
        {
            if let Ok(guard) = self.desktop.lock() {
                if let Some(ref built) = *guard {
                    return built.clone();
                }
            }
            let built: DiveResult<Arc<dyn Desktop>> = (|| {
                let wd = Arc::new(sovereign_dive::win::desktop::WinDesktop::new(
                    sovereign_dive::win::desktop::WinDesktopConfig {
                        excluded_pids: vec![std::process::id()],
                        ..Default::default()
                    },
                )?);
                let _ = self.win_desktop.set(Some(wd.clone()));
                Ok(wd as Arc<dyn Desktop>)
            })();
            if let Ok(mut guard) = self.desktop.lock() {
                *guard = Some(built.clone());
            }
            built
        }
        #[cfg(not(windows))]
        {
            Err(sovereign_dive::DiveError::PlatformUnsupported(
                "WinDesktop is Windows-only".into(),
            ))
        }
    }

    fn new_policy(&self, cancel: CancelSignal) -> Arc<dyn DivePolicy> {
        if let Some(ref p) = self.policy_override {
            return p.clone();
        }
        Arc::new(
            SovereignDivePolicy::new(
                self.dive_cfg.to_policy_config(),
                self.hub.clone(),
                self.audit.clone(),
                cancel,
            ),
        )
    }

    fn loop_config(&self) -> DiveLoopConfig {
        DiveLoopConfig {
            max_turns: self.dive_cfg.max_turns,
            max_seconds: self.dive_cfg.max_seconds,
            max_tokens: self.dive_cfg.max_tokens,
            confirm_timeout_secs: self.dive_cfg.confirm_timeout_secs,
            ..Default::default()
        }
    }
}

fn build_voice(voice_cfg: &VoiceConfig) -> Option<Arc<PushToTalkVoice>> {
    if !voice_cfg.enabled {
        return None;
    }
    match crate::voice::WhisperOnnxEngine::load(voice_cfg) {
        Ok(engine) => Some(Arc::new(PushToTalkVoice::new(
            Arc::new(CpalAudioCapture),
            Arc::new(engine),
            crate::voice::GainStageConfig::default(),
            voice_cfg.engine.clone(),
            voice_cfg.hotkey.clone(),
        ))),
        Err(e) => {
            tracing::warn!("dive voice disabled: Whisper engine failed to load: {e}");
            None
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct StartDiveRunRequest {
    pub task: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub target_app: Option<String>,
    #[serde(default)]
    pub target_hwnd: Option<usize>,
    #[serde(default = "default_source")]
    pub source: String,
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

#[derive(Debug, Deserialize, Default)]
pub struct VoiceStartRequest {
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct VoiceStopRequest {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cancel: Option<bool>,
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

fn fmt_civil(secs: u64) -> String {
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

fn unix_rfc3339_plus(offset_secs: u64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_add(offset_secs))
        .unwrap_or(offset_secs);
    fmt_civil(secs)
}

fn rfc3339_from_ms(ms: u64) -> String {
    fmt_civil(ms / 1000)
}

fn parse_mode(raw: Option<&str>, default: &str) -> Option<Mode> {
    match raw.unwrap_or(default) {
        "dry_run" => Some(Mode::DryRun),
        "background" => Some(Mode::Background),
        "drive" => Some(Mode::Drive),
        _ => None,
    }
}

/// Resolve the run target: explicit hwnd wins; otherwise the foreground
/// window if its executable matches `target_app` (case-insensitive, `.exe` optional).
fn resolve_target(hwnd: Option<usize>, target_app: Option<&str>) -> Result<(Target, String), String> {
    #[cfg(windows)]
    {
        fn norm_app(s: &str) -> String {
            s.trim().to_ascii_lowercase().trim_end_matches(".exe").to_owned()
        }

        let want_hwnd = match hwnd {
            Some(h) => Some(h),
            None => {
                let fg = sovereign_dive::win::uia::foreground_hwnd();
                (fg != 0).then_some(fg)
            }
        };
        let Some(h) = want_hwnd else {
            return Err("no target window (pass target_hwnd or focus the app)".into());
        };
        let target = sovereign_dive::win::uia::target_from_hwnd(h)
            .map_err(|e| format!("target window unavailable: {e}"))?;
        let exe = sovereign_dive::win::uia::process_exe_basename(target.pid).unwrap_or_default();
        if let Some(app) = target_app {
            if !exe.is_empty() && norm_app(app) != norm_app(&exe) {
                return Err(format!(
                    "foreground app '{exe}' does not match target_app '{app}'"
                ));
            }
        }
        let label = if !exe.is_empty() {
            exe
        } else {
            target_app.unwrap_or("foreground").to_string()
        };
        Ok((target, label))
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, target_app);
        Err("window targeting is Windows-only".into())
    }
}

fn grant_error_response(err: &PolicyError) -> Response {
    match err {
        PolicyError::Denied => err_response(StatusCode::FORBIDDEN, "dive_denied", "Run denied by owner."),
        PolicyError::TimedOut => err_response(
            StatusCode::FORBIDDEN,
            "dive_approval_timeout",
            "Run approval timed out (expiry = deny).",
        ),
        PolicyError::Unauthorized => {
            err_response(StatusCode::FORBIDDEN, "dive_unauthorized", "Run requires the workstation owner.")
        }
        PolicyError::ProtectedApp(app) => err_response(
            StatusCode::LOCKED,
            "protected_app",
            &format!("Protected application: {app}"),
        ),
        PolicyError::MaosWindow => err_response(
            StatusCode::LOCKED,
            "maos_window_excluded",
            "MAOS-owned windows are excluded from Dive.",
        ),
    }
}

async fn post_dive_runs_inner(
    runtime: &Arc<DiveRuntime>,
    ctx: &PeerAndCaller,
    body: StartDiveRunRequest,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    if body.task.trim().is_empty() {
        return err_response(StatusCode::BAD_REQUEST, "empty_task", "Task must not be empty.");
    }
    if !runtime.dive_cfg.enabled {
        return err_response(
            StatusCode::FORBIDDEN,
            "dive_disabled",
            "Dive is disabled ([dive].enabled = false).",
        );
    }
    let Some(mode) = parse_mode(body.mode.as_deref(), &runtime.dive_cfg.default_mode) else {
        return err_response(
            StatusCode::BAD_REQUEST,
            "invalid_mode",
            "Mode must be dry_run, background, or drive.",
        );
    };
    let Some(vlm) = runtime.vlm.clone() else {
        return err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "vision_unavailable",
            "Vision model unavailable (GPU coordinator not configured).",
        );
    };
    let desktop = match runtime.desktop() {
        Ok(d) => d,
        Err(e) => {
            return err_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "desktop_unavailable",
                &format!("Desktop unavailable: {e}"),
            )
        }
    };
    #[cfg(test)]
    let (target, target_app) = match &runtime.test_target {
        Some(pair) => pair.clone(),
        None => match resolve_target(body.target_hwnd, body.target_app.as_deref()) {
            Ok(pair) => pair,
            Err(msg) => return err_response(StatusCode::BAD_REQUEST, "target_not_found", &msg),
        },
    };
    #[cfg(not(test))]
    let (target, target_app) = match resolve_target(body.target_hwnd, body.target_app.as_deref()) {
        Ok(pair) => pair,
        Err(msg) => return err_response(StatusCode::BAD_REQUEST, "target_not_found", &msg),
    };

    let run_id = format!("dv_{}", Uuid::new_v4().simple());
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_signal = CancelSignal::new();
    {
        let mut active = runtime.api.active_run.lock().unwrap();
        if active.is_some() {
            return err_response(StatusCode::CONFLICT, "run_active", "A Dive run is already active.");
        }
        *active = Some(ActiveRunState {
            run_id: run_id.clone(),
            cancel: cancel_flag.clone(),
            cancel_signal: Some(cancel_signal.clone()),
        });
    }

    let req = RunRequest {
        run_id: run_id.clone(),
        task: body.task.clone(),
        mode,
        target,
        target_app: target_app.clone(),
        source: body.source.clone(),
    };

    let policy_inner = runtime.new_policy(cancel_signal);
    let (grant_tx, grant_rx) = oneshot::channel::<Result<Lease, PolicyError>>();
    let capture = Arc::new(GrantCapturePolicy {
        inner: policy_inner,
        tx: Mutex::new(Some(grant_tx)),
    });
    let api = runtime.api.clone();
    let api_for_events = api.clone();
    let loop_cfg = runtime.loop_config();
    let engine_run_id = run_id.clone();
    tokio::spawn(async move {
        let policy: Arc<dyn DivePolicy> = capture;
        let _result = run_dive(
            &req,
            &loop_cfg,
            desktop,
            policy,
            vlm,
            cancel_flag,
            move |evt| {
                api_for_events.publish(evt);
            },
        )
        .await;
        let mut active = api.active_run.lock().unwrap();
        if active.as_ref().is_some_and(|a| a.run_id == engine_run_id) {
            *active = None;
        }
    });

    // Relay the engine's grant outcome so the 201 carries the real lease.
    let grant_wait = Duration::from_secs(
        runtime.dive_cfg.to_policy_config().run_approval_timeout.as_secs() + 15,
    );
    match tokio::time::timeout(grant_wait, grant_rx).await {
        Ok(Ok(Ok(lease))) => (
            StatusCode::CREATED,
            Json(StartDiveRunResponse {
                run_id: lease.run_id.clone(),
                state: "thinking".into(),
                lease_expires_at: rfc3339_from_ms(lease.expires_at_ms),
                lease_id: lease.lease_id.clone(),
                approval_id: None,
            }),
        )
            .into_response(),
        Ok(Ok(Err(err))) => grant_error_response(&err),
        Ok(Err(_)) => err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "grant_failed",
            "Run grant channel closed before a lease was issued.",
        ),
        Err(_) => err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "grant_timeout",
            "Timed out waiting for the run grant; the run was not started by this request.",
        ),
    }
}

async fn post_dive_stop_inner(
    runtime: &Arc<DiveRuntime>,
    ctx: &PeerAndCaller,
    id: String,
    body: Option<StopDiveRunRequest>,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    let _reason = body.and_then(|b| b.reason);
    let mut active = runtime.api.active_run.lock().unwrap();
    let Some(cur) = active.as_ref() else {
        return err_response(StatusCode::NOT_FOUND, "run_not_found", "Unknown Dive run.");
    };
    if cur.run_id != id {
        return err_response(StatusCode::NOT_FOUND, "run_not_found", "Unknown Dive run.");
    }
    cur.cancel.store(true, Ordering::Relaxed);
    if let Some(sig) = &cur.cancel_signal {
        sig.cancel();
    }
    *active = None;
    drop(active);

    // Release held keys if a live desktop was built for this run.
    #[cfg(windows)]
    let released_keys: Vec<String> = runtime
        .win_desktop
        .get()
        .and_then(|o| o.as_ref().map(|d| d.stop()))
        .unwrap_or_default();
    #[cfg(not(windows))]
    let released_keys: Vec<String> = Vec::new();
    runtime.api.publish(DiveSseEvent::DiveState(
        sovereign_agent::dive::events::DiveStateEvent {
            run_id: Some(id.clone()),
            state: "stopped".into(),
            mode: runtime.dive_cfg.default_mode.clone(),
            target_app: None,
            turn: 0,
            max_turns: runtime.dive_cfg.max_turns,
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
            "released_keys": released_keys
        })),
    )
        .into_response()
}

fn post_voice_start_inner(runtime: &Arc<DiveRuntime>, ctx: &PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    let Some(voice) = runtime.voice.clone() else {
        return err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "voice_unavailable",
            "Voice capture is not enabled on this build ([voice].enabled).",
        );
    };
    let session_id = format!("vs_{}", Uuid::new_v4().simple());
    match voice.start(session_id) {
        Ok(sid) => (
            StatusCode::OK,
            Json(json!({
                "session_id": sid,
                "engine": voice.engine(),
                "hotkey": voice.hotkey(),
            })),
        )
            .into_response(),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("already active") {
                err_response(StatusCode::CONFLICT, "voice_capture_active", &msg)
            } else {
                err_response(StatusCode::SERVICE_UNAVAILABLE, "voice_unavailable", &msg)
            }
        }
    }
}

fn post_voice_stop_inner(
    runtime: &Arc<DiveRuntime>,
    ctx: &PeerAndCaller,
    body: Option<VoiceStopRequest>,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    let Some(voice) = runtime.voice.clone() else {
        return err_response(
            StatusCode::NOT_FOUND,
            "no_active_voice",
            "No active voice capture session.",
        );
    };
    let req = body.unwrap_or_default();
    let api = runtime.api.clone();
    let mut emit = |ev: VoiceCaptionEvent| {
        api.publish(DiveSseEvent::DiveCaption(
            sovereign_agent::dive::events::DiveCaptionEvent {
                session_id: ev.session_id.clone(),
                text: ev.text.clone(),
                is_final: ev.is_final,
                engine: ev.engine.clone(),
                confidence: ev.confidence,
                ts: ev.ts.clone(),
            },
        ));
    };
    match voice.stop(req.session_id.as_deref(), req.cancel.unwrap_or(false), &mut emit) {
        Ok(r) => (
            StatusCode::OK,
            Json(json!({
                "session_id": r.session_id,
                "final_text": r.final_text,
                "rtf": r.rtf,
                "duration_ms": r.duration_ms,
                "cancelled": r.cancelled,
            })),
        )
            .into_response(),
        Err(e) => err_response(StatusCode::NOT_FOUND, "no_active_voice", &e.to_string()),
    }
}

async fn post_dive_runs(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
    Json(body): Json<StartDiveRunRequest>,
) -> Response {
    post_dive_runs_inner(&runtime, &ctx, body).await
}

async fn post_dive_stop(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
    Path(id): Path<String>,
    body: Option<Json<StopDiveRunRequest>>,
) -> Response {
    post_dive_stop_inner(&runtime, &ctx, id, body.map(|b| b.0)).await
}

async fn post_voice_start(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
    _body: Option<Json<VoiceStartRequest>>,
) -> Response {
    post_voice_start_inner(&runtime, &ctx)
}

async fn post_voice_stop(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
    body: Option<Json<VoiceStopRequest>>,
) -> Response {
    post_voice_stop_inner(&runtime, &ctx, body.map(|b| b.0))
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/dive/runs", post(post_dive_runs))
        .route("/dive/runs/{id}/stop", post(post_dive_stop))
        .route("/dive/voice/start", post(post_voice_start))
        .route("/dive/voice/stop", post(post_voice_stop))
        .route("/dive/events", get(get_dive_events))
        .layer(Extension(state.dive.clone()))
        .layer(axum::middleware::from_fn_with_state(
            state,
            crate::dive_auth::require_dive_owner,
        ))
}

async fn get_dive_events(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
    headers: HeaderMap,
) -> Response {
    if let Some(resp) = check_loopback_and_owner(&ctx) {
        return resp;
    }
    let state = &runtime.api;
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
    use sovereign_agent::dive::engine::{DiveVlm, TurnInput, TurnOutput, VerifyOutput};
    use sovereign_agent::dive::seam::{GateVerdict, RevokeReason};
    use sovereign_dive::{DiveResult, FakeDesktop};
    use std::sync::atomic::AtomicBool as StdAtomicBool;

    fn admin_ctx() -> PeerAndCaller {
        PeerAndCaller {
            peer: Some("127.0.0.1:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(Caller::workstation_admin()),
        }
    }

    fn lan_ctx() -> PeerAndCaller {
        PeerAndCaller {
            peer: Some("192.168.1.50:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(Caller::workstation_admin()),
        }
    }

    fn user_ctx() -> PeerAndCaller {
        PeerAndCaller {
            peer: Some("127.0.0.1:54321".parse::<SocketAddr>().unwrap()),
            caller: Some(Caller::new("u_guest", vec![], vec!["public".into()])),
        }
    }

    struct StubPolicy {
        deny_grant: bool,
    }

    #[async_trait::async_trait]
    impl DivePolicy for StubPolicy {
        async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
            if self.deny_grant {
                return Err(PolicyError::Denied);
            }
            Ok(Lease {
                lease_id: "dl_test".into(),
                run_id: req.run_id.clone(),
                target: req.target,
                expires_at_ms: 9_999_999_999_999,
            })
        }

        fn lease_alive(&self, _lease: &Lease) -> bool {
            true
        }

        fn assess(&self, _cmd: &sovereign_dive::Command, _t: Option<&AxElement>, _o: &Observation) -> GateVerdict {
            GateVerdict::Allow
        }

        async fn confirm_action(&self, _l: &Lease, _c: &sovereign_dive::Command, _r: &str) -> bool {
            true
        }

        fn revoke(&self, _l: &Lease, _r: RevokeReason) {}
    }

    struct StubVlm {
        release: Arc<StdAtomicBool>,
    }

    #[async_trait::async_trait]
    impl DiveVlm for StubVlm {
        async fn complete_turn(&self, _input: TurnInput) -> DiveResult<TurnOutput> {
            while !self.release.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(TurnOutput {
                text: "done \"ok\"".into(),
                truncated: false,
            })
        }

        async fn verify_completion(
            &self,
            _s: &str,
            _u: &str,
            _f: &[u8],
        ) -> DiveResult<VerifyOutput> {
            Ok(VerifyOutput {
                complete: true,
                reason: "stub".into(),
            })
        }
    }

    fn test_runtime(enabled: bool, deny_grant: bool) -> Arc<DiveRuntime> {
        let release = Arc::new(StdAtomicBool::new(false));
        let rt = DiveRuntime {
            api: DiveApiState::default(),
            dive_cfg: DiveConfig {
                enabled,
                ..Default::default()
            },
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(Arc::new(StubVlm { release }) as Arc<dyn DiveVlm>),
            voice: None,
            desktop: Mutex::new(None),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: Some(Arc::new(StubPolicy { deny_grant })),
            test_target: Some((Target::new(4242, 9999, 0x1000), "Notepad".into())),
        };
        *rt.desktop.lock().unwrap() = Some(Ok(Arc::new(FakeDesktop::default_fixture())));
        Arc::new(rt)
    }

    #[tokio::test]
    async fn rejects_non_loopback_and_non_admin_callers() {
        let rt = test_runtime(true, false);
        let req = || StartDiveRunRequest {
            task: "test".into(),
            mode: Some("dry_run".into()),
            target_app: None,
            target_hwnd: Some(0x1000),
            source: "text".into(),
        };
        let r_lan = post_dive_runs_inner(&rt, &lan_ctx(), req()).await;
        assert_eq!(r_lan.status(), StatusCode::FORBIDDEN);
        let r_user = post_dive_runs_inner(&rt, &user_ctx(), req()).await;
        assert_eq!(r_user.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn disabled_returns_403_before_any_spawn() {
        let rt = test_runtime(false, false);
        let r = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "scroll down".into(),
                mode: Some("dry_run".into()),
                target_app: None,
                target_hwnd: Some(0x1000),
                source: "text".into(),
            },
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn grant_denied_returns_403_not_a_fake_lease() {
        let rt = test_runtime(true, true);
        let r = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "scroll down".into(),
                mode: Some("dry_run".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "text".into(),
            },
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn lifecycle_create_conflict_stop_and_event_replay() {
        let rt = test_runtime(true, false);
        let created = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "click the OK button".into(),
                mode: Some("dry_run".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "text".into(),
            },
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED, "create must 201 with real lease");
        let run_id = rt.api.active_run_id().expect("active run id");

        let conflict = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "another".into(),
                mode: Some("dry_run".into()),
                target_app: None,
                target_hwnd: Some(0x1000),
                source: "text".into(),
            },
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let stopped = post_dive_stop_inner(&rt, &admin_ctx(), run_id, None).await;
        assert_eq!(stopped.status(), StatusCode::OK);
        assert!(rt.api.active_run_id().is_none());
        assert!(rt.api.replay_after(0).len() >= 2);
    }

    #[test]
    fn voice_handlers_without_engine_return_404() {
        let rt = test_runtime(true, false);
        let r = post_voice_stop_inner(&rt, &admin_ctx(), None);
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = post_voice_start_inner(&rt, &admin_ctx());
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
