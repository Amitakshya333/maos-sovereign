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
use sovereign_agent::dive::engine::{
    run_dive_with_hooks, DiveActionAudit, DiveInstantAudit, DiveLoopConfig, DiveLoopHooks, DiveVlm,
    TargetResolver,
};
use sovereign_agent::dive::instant::match_task_app_hint;
use sovereign_agent::dive::events::{DiveConfirmEvent, DiveSseEvent};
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
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use crate::config::{DiveConfig, VoiceConfig};
use crate::server::AppState;
use crate::tts::{ParadeeSynthesizer, ParadeeTtsSpeaker, TtsSpeaker, VoiceSpeechGate};
use crate::voice::{CpalAudioCapture, DiveCaptionEvent as VoiceCaptionEvent, PushToTalkVoice};

const EVENT_RING_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub struct SequencedDiveEvent {
    pub seq: u64,
    pub event: DiveSseEvent,
}

const MAX_SESSION_STEPS: usize = 6;

/// Ephemeral in-memory continuity state for the active Dive session.
/// Never persisted to disk or written to Ring memory (`PLAN.md` taint rule).
#[derive(Debug, Default, Clone)]
pub struct DiveSessionState {
    pub last_target: Option<Target>,
    pub last_target_app: Option<String>,
    pub steps: VecDeque<String>,
}

impl DiveSessionState {
    pub fn record(&mut self, target: Target, target_app: String, step_summary: Option<String>) {
        self.last_target = Some(target);
        self.last_target_app = Some(target_app);
        if let Some(s) = step_summary.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
            self.steps.push_back(s);
            while self.steps.len() > MAX_SESSION_STEPS {
                self.steps.pop_front();
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_target = None;
        self.last_target_app = None;
        self.steps.clear();
    }

    pub fn steps_vec(&self) -> Vec<String> {
        self.steps.iter().cloned().collect()
    }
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

    pub fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn active_run_id(&self) -> Option<String> {
        self.active_run
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.run_id.clone())
    }

    pub fn clear_active_run(&self, run_id: &str) {
        let mut active = self.active_run.lock().unwrap();
        if active.as_ref().is_some_and(|a| a.run_id == run_id) {
            *active = None;
        }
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

    /// On client reconnect (`last_id = Some(n)`), replay everything after `n`.
    /// On fresh connect (`last_id = None`), only replay buffered events for the
    /// currently active run so opening Dive never resurrects old finished runs
    /// or stale voice captions.
    pub fn replay_for_connect(&self, last_id: Option<u64>) -> Vec<SequencedDiveEvent> {
        if let Some(id) = last_id {
            return self.replay_after(id);
        }
        let Some(active_id) = self.active_run_id() else {
            return Vec::new();
        };
        self.ring
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                e.event
                    .data_json()
                    .get("run_id")
                    .and_then(|v| v.as_str())
                    == Some(active_id.as_str())
            })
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

/// PIDs belonging to MAOS processes (this daemon plus Tauri desktop if provided).
fn maos_excluded_pids() -> Vec<u32> {
    let mut pids = vec![std::process::id()];
    if let Ok(raw) = std::env::var("MAOS_DESKTOP_PID") {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            if pid > 0 && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    pids
}

fn norm_exe_name(s: &str) -> String {
    s.trim().to_ascii_lowercase().trim_end_matches(".exe").to_owned()
}

fn is_maos_exe(exe: &str) -> bool {
    matches!(norm_exe_name(exe).as_str(), "maos-sovereign-desktop" | "sovereign")
}

#[cfg(windows)]
fn app_match_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "vs code" | "vscode" | "visual studio code" | "code") {
        return "code".to_owned();
    }
    if let Some((exe, _)) = sovereign_dive::win::actions::builtin_windows_app(name) {
        return norm_exe_name(exe);
    }
    norm_exe_name(name)
}

#[cfg(not(windows))]
fn app_match_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "vs code" | "vscode" | "visual studio code" | "code") {
        return "code".to_owned();
    }
    norm_exe_name(name)
}

struct LiveTargetResolver {
    excluded_pids: Vec<u32>,
    protected_apps: Vec<String>,
}

impl LiveTargetResolver {
    fn new(excluded_pids: Vec<u32>, protected_apps: Vec<String>) -> Self {
        Self {
            excluded_pids,
            protected_apps,
        }
    }

    #[cfg(windows)]
    fn candidate_from_hwnd(&self, hwnd: usize) -> Option<(Target, String)> {
        let target = sovereign_dive::win::uia::target_from_hwnd(hwnd).ok()?;
        let exe = sovereign_dive::win::uia::process_exe_basename(target.pid).unwrap_or_default();
        let hosted_exe = if norm_exe_name(&exe) == "applicationframehost" {
            let app_pid = sovereign_dive::win::uia::window_app_pid(hwnd);
            if app_pid != 0 && app_pid != target.pid {
                if sovereign_dive::win::uia::is_excluded_pid(app_pid, &self.excluded_pids) {
                    return None;
                }
                sovereign_dive::win::uia::process_exe_basename(app_pid)
            } else {
                None
            }
        } else {
            None
        };
        let effective_exe = hosted_exe.as_deref().unwrap_or(exe.as_str());
        if sovereign_dive::win::uia::is_excluded_pid(target.pid, &self.excluded_pids)
            || is_maos_exe(&exe)
            || is_maos_exe(effective_exe)
            || sovereign_safety::dive_gate::is_protected_app(&exe, &self.protected_apps)
            || sovereign_safety::dive_gate::is_protected_app(effective_exe, &self.protected_apps)
        {
            return None;
        }
        let label = if !effective_exe.is_empty() {
            effective_exe.to_string()
        } else {
            "app".to_string()
        };
        Some((target, label))
    }
}

#[async_trait::async_trait]
impl TargetResolver for LiveTargetResolver {
    fn snapshot_windows(&self, app_name: &str) -> Vec<usize> {
        #[cfg(windows)]
        {
            let key = app_match_key(app_name);
            sovereign_dive::win::uia::find_matching_windows(&key)
        }
        #[cfg(not(windows))]
        {
            let _ = app_name;
            Vec::new()
        }
    }

    async fn resolve_opened_target(
        &self,
        app_name: &str,
        before_hwnds: &[usize],
    ) -> Option<(Target, String)> {
        #[cfg(windows)]
        {
            let key = app_match_key(app_name);
            let before = before_hwnds.to_vec();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            let fallback_after = tokio::time::Instant::now() + Duration::from_millis(1500);
            loop {
                let matches = sovereign_dive::win::uia::find_matching_windows(&key);
                // Prefer newly opened windows first.
                for hwnd in matches.iter().copied() {
                    if !before.contains(&hwnd) {
                        if let Some(pair) = self.candidate_from_hwnd(hwnd) {
                            return Some(pair);
                        }
                    }
                }
                // Fall back to an existing matching window (e.g. single-instance app focus).
                if tokio::time::Instant::now() >= fallback_after {
                    for hwnd in matches.iter().copied() {
                        if let Some(pair) = self.candidate_from_hwnd(hwnd) {
                            return Some(pair);
                        }
                    }
                }
                if tokio::time::Instant::now() >= deadline {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (app_name, before_hwnds);
            None
        }
    }
}

/// Live Dive runtime: SSE state + lazily-built desktop + VLM + voice + TTS + per-run policy factory inputs.
pub struct DiveRuntime {
    pub api: DiveApiState,
    pub speech_gate: Arc<VoiceSpeechGate>,
    pub session: Arc<Mutex<DiveSessionState>>,
    dive_cfg: DiveConfig,
    voice_cfg: VoiceConfig,
    hub: Arc<ApprovalHub>,
    audit: Option<Arc<AuditLog>>,
    vlm: Option<Arc<dyn DiveVlm>>,
    voice: Option<Arc<PushToTalkVoice>>,
    voice_error: Option<String>,
    tts: Option<Arc<dyn TtsSpeaker>>,
    tts_error: Option<String>,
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
        let speech_gate = Arc::new(VoiceSpeechGate::new());
        let (voice, voice_error) = build_voice(voice_cfg, Arc::clone(&speech_gate));
        let (tts, tts_error) = build_tts(voice_cfg, Arc::clone(&speech_gate));
        Self {
            api: DiveApiState::default(),
            speech_gate,
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: dive_cfg.clone(),
            voice_cfg: voice_cfg.clone(),
            hub,
            audit,
            vlm,
            voice,
            voice_error,
            tts,
            tts_error,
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
                        excluded_pids: maos_excluded_pids(),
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
            if let Ok(guard) = self.desktop.lock() {
                if let Some(ref built) = *guard {
                    return built.clone();
                }
            }
            Err(sovereign_dive::DiveError::PlatformUnsupported(
                "WinDesktop is Windows-only".into(),
            ))
        }
    }

    fn new_policy(&self, cancel: CancelSignal) -> Arc<dyn DivePolicy> {
        if let Some(ref p) = self.policy_override {
            return p.clone();
        }
        let mut policy_cfg = self.dive_cfg.to_policy_config();
        for pid in maos_excluded_pids() {
            if !policy_cfg.excluded_pids.contains(&pid) {
                policy_cfg.excluded_pids.push(pid);
            }
        }
        let api = self.api.clone();
        let sink: sovereign_agent::dive::policy::ConfirmEventSink = Arc::new(move |val| {
            match serde_json::from_value::<DiveConfirmEvent>(val) {
                Ok(evt) => {
                    api.publish(DiveSseEvent::DiveConfirm(evt));
                }
                Err(e) => {
                    tracing::warn!("dive confirm event dropped (bad payload): {e}");
                }
            }
        });
        Arc::new(
            SovereignDivePolicy::new(
                policy_cfg,
                self.hub.clone(),
                self.audit.clone(),
                cancel,
            )
            .with_confirm_sink(sink),
        )
    }

    fn reset_desktop_for_new_run(&self) {
        #[cfg(windows)]
        if let Some(Some(wd)) = self.win_desktop.get() {
            wd.reset_for_new_run();
        }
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

fn build_voice(
    voice_cfg: &VoiceConfig,
    speech_gate: Arc<VoiceSpeechGate>,
) -> (Option<Arc<PushToTalkVoice>>, Option<String>) {
    if !voice_cfg.enabled {
        return (None, Some("Mouse Wispr is disabled ([voice].enabled = false).".to_owned()));
    }
    match crate::voice::WhisperOnnxEngine::load(voice_cfg) {
        Ok(engine) => (
            Some(Arc::new(
                PushToTalkVoice::new(
                    Arc::new(CpalAudioCapture::with_speech_gate(Arc::clone(&speech_gate))),
                    Arc::new(engine),
                    crate::voice::GainStageConfig::default(),
                    voice_cfg.engine.clone(),
                    voice_cfg.hotkey.clone(),
                )
                .with_speech_gate(speech_gate),
            )),
            None,
        ),
        Err(e) => {
            let msg = format!("Whisper model failed to load: {e}");
            tracing::warn!("dive voice disabled: {msg}");
            (None, Some(msg))
        }
    }
}

fn build_tts(
    voice_cfg: &VoiceConfig,
    speech_gate: Arc<VoiceSpeechGate>,
) -> (Option<Arc<dyn TtsSpeaker>>, Option<String>) {
    if !voice_cfg.tts_enabled {
        return (None, None);
    }
    match ParadeeSynthesizer::load(voice_cfg) {
        Ok(synth) => match ParadeeTtsSpeaker::new(
            Arc::new(synth),
            speech_gate,
            voice_cfg.tts_voice.clone(),
            voice_cfg.tts_speed,
        ) {
            Ok(speaker) => (Some(Arc::new(speaker) as Arc<dyn TtsSpeaker>), None),
            Err(e) => {
                let msg = format!("Paradee TTS worker failed to start: {e}");
                tracing::warn!("dive tts disabled: {msg}");
                (None, Some(msg))
            }
        },
        Err(e) => {
            let msg = format!("Paradee TTS model failed to load: {e}");
            tracing::warn!("dive tts disabled: {msg}");
            (None, Some(msg))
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
    /// When true, suppresses Paradee TTS talk-back for this run even when `source == "voice"`.
    #[serde(default)]
    pub tts_muted: bool,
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
    pub resolved_target_app: String,
    pub resolved_target_hwnd: usize,
    pub auto_targeted: bool,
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

fn is_loopback_peer(ip: std::net::IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    match ip {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
        std::net::IpAddr::V4(_) => false,
    }
}

fn check_loopback_and_owner(ctx: &PeerAndCaller) -> Option<Response> {
    if let Some(addr) = ctx.peer {
        if !is_loopback_peer(addr.ip()) {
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
/// Automatically pick the best non-MAOS, non-protected target window when
/// the user didn't pick a manual override:
/// 1) App hinted directly by `task` (e.g. `"add 7 + 7"` -> open Calculator),
/// 2) Last active window from this continuous Dive session (if still alive),
/// 3) Current foreground non-MAOS window,
/// 4) First visible non-MAOS window.
#[cfg(windows)]
fn resolve_auto_target(
    task: &str,
    session_last: Option<(Target, String)>,
    excluded_pids: &[u32],
    protected_apps: &[String],
) -> Result<(Target, String), (StatusCode, &'static str, String)> {
    let is_safe = |hwnd: usize| -> Option<(Target, String)> {
        if sovereign_dive::win::uia::is_window_minimized(hwnd) {
            return None;
        }
        let (target, label) = resolve_target(Some(hwnd), None, excluded_pids).ok()?;
        if sovereign_safety::dive_gate::is_protected_app(&label, protected_apps) {
            return None;
        }
        Some((target, label))
    };

    if let Some(hint) = match_task_app_hint(task) {
        let key = app_match_key(hint);
        for hwnd in sovereign_dive::win::uia::find_matching_windows(&key) {
            if let Some(pair) = is_safe(hwnd) {
                return Ok(pair);
            }
        }
    }

    if let Some((last_target, _last_app)) = session_last {
        if let Some(pair) = is_safe(last_target.hwnd) {
            return Ok(pair);
        }
    }

    let fg = sovereign_dive::win::uia::foreground_hwnd();
    if fg != 0 {
        if let Some(pair) = is_safe(fg) {
            return Ok(pair);
        }
    }

    for win in sovereign_dive::win::uia::list_target_windows(excluded_pids) {
        if let Some(pair) = is_safe(win.hwnd) {
            return Ok(pair);
        }
    }

    Err((
        StatusCode::BAD_REQUEST,
        "target_not_found",
        "No target window is open. Open an app window and try again.".into(),
    ))
}

#[cfg(not(windows))]
fn resolve_auto_target(
    _task: &str,
    _session_last: Option<(Target, String)>,
    _excluded_pids: &[u32],
    _protected_apps: &[String],
) -> Result<(Target, String), (StatusCode, &'static str, String)> {
    Err((
        StatusCode::BAD_REQUEST,
        "target_not_found",
        "Window targeting is Windows-only.".into(),
    ))
}

fn resolve_target(
    hwnd: Option<usize>,
    target_app: Option<&str>,
    excluded_pids: &[u32],
) -> Result<(Target, String), (StatusCode, &'static str, String)> {
    #[cfg(windows)]
    {
        let want_hwnd = match hwnd {
            Some(h) => Some(h),
            None => {
                let fg = sovereign_dive::win::uia::foreground_hwnd();
                (fg != 0).then_some(fg)
            }
        };
        let Some(h) = want_hwnd else {
            return Err((
                StatusCode::BAD_REQUEST,
                "target_not_found",
                "No target window is selected. Open another app window and pick it in Dive.".into(),
            ));
        };
        let target = sovereign_dive::win::uia::target_from_hwnd(h).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                "target_not_found",
                format!("Target window unavailable: {e}"),
            )
        })?;
        let exe = sovereign_dive::win::uia::process_exe_basename(target.pid).unwrap_or_default();
        let hosted_exe = if norm_exe_name(&exe) == "applicationframehost" {
            let app_pid = sovereign_dive::win::uia::window_app_pid(h);
            if app_pid != 0 && app_pid != target.pid {
                if sovereign_dive::win::uia::is_excluded_pid(app_pid, excluded_pids) {
                    return Err((
                        StatusCode::LOCKED,
                        "maos_window_excluded",
                        "Cannot target the MAOS window itself. Pick another app window in Dive."
                            .into(),
                    ));
                }
                sovereign_dive::win::uia::process_exe_basename(app_pid)
            } else {
                None
            }
        } else {
            None
        };
        let effective_exe = hosted_exe.as_deref().unwrap_or(exe.as_str());
        if sovereign_dive::win::uia::is_excluded_pid(target.pid, excluded_pids)
            || is_maos_exe(&exe)
            || is_maos_exe(effective_exe)
        {
            return Err((
                StatusCode::LOCKED,
                "maos_window_excluded",
                "Cannot target the MAOS window itself. Pick another app window in Dive.".into(),
            ));
        }
        if let Some(app) = target_app {
            let want = norm_exe_name(app);
            let matches_frame = !exe.is_empty() && want == norm_exe_name(&exe);
            let matches_hosted =
                hosted_exe.as_deref().is_some_and(|h_exe| want == norm_exe_name(h_exe));
            if !exe.is_empty() && !matches_frame && !matches_hosted {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "target_not_found",
                    format!(
                        "Foreground app '{effective_exe}' does not match target_app '{app}'."
                    ),
                ));
            }
        }
        let label = if !effective_exe.is_empty() {
            effective_exe.to_string()
        } else {
            target_app.unwrap_or("foreground").to_string()
        };
        Ok((target, label))
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, target_app, excluded_pids);
        Err((
            StatusCode::BAD_REQUEST,
            "target_not_found",
            "Window targeting is Windows-only.".into(),
        ))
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
    let excluded_pids = maos_excluded_pids();
    let auto_targeted = body.target_hwnd.is_none() && body.target_app.is_none();
    let (session_last, prior_steps) = {
        let guard = runtime.session.lock().unwrap();
        let last = guard
            .last_target
            .zip(guard.last_target_app.clone());
        (last, guard.steps_vec())
    };
    #[cfg(test)]
    let (target, target_app) = match &runtime.test_target {
        Some(pair) => pair.clone(),
        None => {
            if auto_targeted {
                match resolve_auto_target(
                    &body.task,
                    session_last,
                    &excluded_pids,
                    &runtime.dive_cfg.protected_apps,
                ) {
                    Ok(pair) => pair,
                    Err((status, code, msg)) => return err_response(status, code, &msg),
                }
            } else {
                match resolve_target(body.target_hwnd, body.target_app.as_deref(), &excluded_pids) {
                    Ok(pair) => pair,
                    Err((status, code, msg)) => return err_response(status, code, &msg),
                }
            }
        }
    };
    #[cfg(not(test))]
    let (target, target_app) = if auto_targeted {
        match resolve_auto_target(
            &body.task,
            session_last,
            &excluded_pids,
            &runtime.dive_cfg.protected_apps,
        ) {
            Ok(pair) => pair,
            Err((status, code, msg)) => return err_response(status, code, &msg),
        }
    } else {
        match resolve_target(body.target_hwnd, body.target_app.as_deref(), &excluded_pids) {
            Ok(pair) => pair,
            Err((status, code, msg)) => return err_response(status, code, &msg),
        }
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
    // Clear stop/pause flags from any earlier stopped run before starting fresh.
    runtime.reset_desktop_for_new_run();

    let req = RunRequest {
        run_id: run_id.clone(),
        task: body.task.clone(),
        mode,
        target,
        target_app: target_app.clone(),
        source: body.source.clone(),
    };

    let policy_inner = runtime.new_policy(cancel_signal.clone());
    let (grant_tx, grant_rx) = oneshot::channel::<Result<Lease, PolicyError>>();
    let capture = Arc::new(GrantCapturePolicy {
        inner: policy_inner,
        tx: Mutex::new(Some(grant_tx)),
    });
    let api = runtime.api.clone();
    let api_for_events = api.clone();
    let loop_cfg = runtime.loop_config();
    let engine_run_id = run_id.clone();
    let task_cancel = cancel_flag.clone();
    let tts = runtime.tts.clone();
    let tts_muted = body.tts_muted;
    let spoken_mode = mode;
    let spoken_target_app = target_app.clone();
    let audit_for_actions = runtime.audit.clone();
    let audit_for_instant = runtime.audit.clone();
    let resolver = Arc::new(LiveTargetResolver::new(
        excluded_pids.clone(),
        runtime.dive_cfg.protected_apps.clone(),
    ));
    let session_for_task = runtime.session.clone();
    let hooks = DiveLoopHooks {
        on_action_audit: Some(Arc::new(move |rec: DiveActionAudit| {
            if let Some(ref log) = audit_for_actions {
                let _ = log.append(json!({
                    "type": "dive_action",
                    "run_id": rec.run_id,
                    "turn": rec.turn,
                    "seq": rec.seq,
                    "verb": rec.verb,
                    "mode": rec.mode,
                    "target_app": rec.target_app,
                    "target_role": rec.target_role,
                    "target_name": rec.target_name,
                    "gate_verdict": rec.gate_verdict,
                    "outcome": rec.outcome,
                    "settle": rec.settle,
                    "typed_len": rec.typed_len,
                    "typed_sha256": rec.typed_sha256,
                }));
            }
        })),
        on_instant_audit: Some(Arc::new(move |rec: DiveInstantAudit| {
            if let Some(ref log) = audit_for_instant {
                let _ = log.append(json!({
                    "type": "dive_instant_command",
                    "run_id": rec.run_id,
                    "verb": rec.verb,
                    "mode": rec.mode,
                    "target_app": rec.target_app,
                    "gate_verdict": rec.gate_verdict,
                    "outcome": rec.outcome,
                    "typed_len": rec.typed_len,
                    "typed_sha256": rec.typed_sha256,
                }));
            }
        })),
        target_resolver: Some(resolver),
        prior_steps,
    };
    tokio::spawn(async move {
        let policy: Arc<dyn DivePolicy> = capture;
        let result = run_dive_with_hooks(
            &req,
            &loop_cfg,
            desktop,
            policy,
            vlm,
            task_cancel,
            hooks,
            move |evt| {
                api_for_events.publish(evt);
            },
        )
        .await;
        if let Ok(mut s) = session_for_task.lock() {
            let safe_step = if result.had_typed_input {
                Some(format!("{} on {}", result.status.as_str(), result.final_target_app))
            } else {
                result
                    .model_summary
                    .clone()
                    .or_else(|| Some(format!("{} on {}", result.status.as_str(), result.final_target_app)))
            };
            s.record(result.final_target, result.final_target_app.clone(), safe_step);
        }
        api.clear_active_run(&engine_run_id);

        // Speak ONLY after voice-initiated requests when not muted, using sanitized outcome summary
        // (never typed text, never secrets, never req.task or raw captions).
        if req.source == "voice" && !tts_muted {
            if let Some(ref speaker) = tts {
                let spoken = crate::tts::sanitize_spoken_outcome(
                    result.status.as_str(),
                    spoken_mode,
                    result.model_summary.as_deref(),
                    result.verify_reason.as_deref(),
                    Some(spoken_target_app.as_str()),
                    result.had_typed_input,
                    &result.typed_inputs,
                );
                speaker.speak(spoken);
            }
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
                resolved_target_app: target_app,
                resolved_target_hwnd: target.hwnd,
                auto_targeted,
            }),
        )
            .into_response(),
        Ok(Ok(Err(err))) => {
            runtime.api.clear_active_run(&run_id);
            grant_error_response(&err)
        }
        Ok(Err(_)) => {
            cancel_flag.store(true, Ordering::Relaxed);
            cancel_signal.cancel();
            runtime.api.clear_active_run(&run_id);
            err_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "grant_failed",
                "Run grant channel closed before a lease was issued.",
            )
        }
        Err(_) => {
            cancel_flag.store(true, Ordering::Relaxed);
            cancel_signal.cancel();
            runtime.api.clear_active_run(&run_id);
            err_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "grant_timeout",
                "Timed out waiting for the run grant; the run was not started by this request.",
            )
        }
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
        let msg = runtime
            .voice_error
            .as_deref()
            .unwrap_or("Voice capture is not enabled on this build ([voice].enabled).");
        return err_response(StatusCode::SERVICE_UNAVAILABLE, "voice_unavailable", msg);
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

fn get_dive_status_inner(runtime: &Arc<DiveRuntime>, ctx: &PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    let (last_target_app, last_target_hwnd, session_steps) = {
        let s = runtime.session.lock().unwrap();
        (
            s.last_target_app.clone(),
            s.last_target.map(|t| t.hwnd),
            s.steps_vec(),
        )
    };
    (
        StatusCode::OK,
        Json(json!({
            "enabled": runtime.dive_cfg.enabled,
            "default_mode": runtime.dive_cfg.default_mode,
            "dive_available": runtime.dive_cfg.enabled && runtime.vlm.is_some(),
            "voice_enabled": runtime.voice.is_some(),
            "voice_engine": runtime.voice_cfg.engine,
            "voice_hotkey": runtime.voice_cfg.hotkey,
            "voice_error": runtime.voice_error,
            "tts_enabled": runtime.tts.is_some(),
            "tts_voice": runtime.voice_cfg.tts_voice,
            "tts_error": runtime.tts_error,
            "last_target_app": last_target_app,
            "last_target_hwnd": last_target_hwnd,
            "session_steps": session_steps,
        })),
    )
        .into_response()
}

fn post_dive_session_reset_inner(runtime: &Arc<DiveRuntime>, ctx: &PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    runtime.session.lock().unwrap().reset();
    (StatusCode::OK, Json(json!({ "reset": true }))).into_response()
}

async fn post_dive_session_reset(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
) -> Response {
    post_dive_session_reset_inner(&runtime, &ctx)
}

async fn get_dive_status(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
) -> Response {
    get_dive_status_inner(&runtime, &ctx)
}

fn get_dive_windows_inner(runtime: &Arc<DiveRuntime>, ctx: &PeerAndCaller) -> Response {
    if let Some(resp) = check_loopback_and_owner(ctx) {
        return resp;
    }
    #[cfg(windows)]
    let windows: Vec<serde_json::Value> = {
        let excluded = maos_excluded_pids();
        sovereign_dive::win::uia::list_target_windows(&excluded)
            .into_iter()
            .filter(|w| {
                !is_maos_exe(&w.app)
                    && !sovereign_safety::dive_gate::is_protected_app(
                        &w.app,
                        &runtime.dive_cfg.protected_apps,
                    )
            })
            .map(|w| {
                json!({
                    "hwnd": w.hwnd,
                    "pid": w.pid,
                    "app": w.app,
                    "title": w.title,
                })
            })
            .collect()
    };
    #[cfg(not(windows))]
    let windows: Vec<serde_json::Value> = {
        let _ = runtime;
        Vec::new()
    };
    (StatusCode::OK, Json(json!({ "windows": windows }))).into_response()
}

async fn get_dive_windows(
    Extension(runtime): Extension<Arc<DiveRuntime>>,
    ctx: PeerAndCaller,
) -> Response {
    get_dive_windows_inner(&runtime, &ctx)
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/dive/status", get(get_dive_status))
        .route("/dive/windows", get(get_dive_windows))
        .route("/dive/session/reset", post(post_dive_session_reset))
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
        .and_then(|s| s.parse::<u64>().ok());

    // Subscribe before snapshotting replay buffer so events published in between
    // are never dropped; deduplicate overlap by seq and close cleanly on Lagged
    // so reconnecting clients resume from Last-Event-ID.
    let rx = state.tx.subscribe();
    // If client cursor exceeds this boot's latest seq (e.g. daemon restarted and
    // reset in-memory counters to 0), reset cursor instead of black-holing events.
    let current_seq = state.current_seq();
    let effective_last_id = match last_id {
        Some(id) if id > current_seq => None,
        other => other,
    };
    let replay = state.replay_for_connect(effective_last_id);
    let initial_seq = replay
        .last()
        .map(|item| item.seq)
        .unwrap_or_else(|| effective_last_id.unwrap_or(0));

    let replay_stream = stream::iter(replay.into_iter().map(|item| {
        Ok::<Event, Infallible>(
            Event::default()
                .id(item.seq.to_string())
                .event(item.event.event_name())
                .data(item.event.data_json().to_string()),
        )
    }));

    let live_stream = stream::unfold((rx, initial_seq), |(mut rx, last_seq)| async move {
        loop {
            match rx.recv().await {
                Ok(item) if item.seq <= last_seq => continue,
                Ok(item) => {
                    let seq = item.seq;
                    let evt = Event::default()
                        .id(seq.to_string())
                        .event(item.event.event_name())
                        .data(item.event.data_json().to_string());
                    return Some((Ok::<Event, Infallible>(evt), (rx, seq)));
                }
                Err(broadcast::error::RecvError::Lagged(_))
                | Err(broadcast::error::RecvError::Closed) => return None,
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
            speech_gate: Arc::new(VoiceSpeechGate::new()),
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: DiveConfig {
                enabled,
                ..Default::default()
            },
            voice_cfg: VoiceConfig::default(),
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(Arc::new(StubVlm { release }) as Arc<dyn DiveVlm>),
            voice: None,
            voice_error: Some("Mouse Wispr is disabled ([voice].enabled = false).".to_owned()),
            tts: None,
            tts_error: None,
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
            tts_muted: false,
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
                tts_muted: false,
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
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(rt.api.active_run_id().is_none());
    }

    #[tokio::test]
    async fn grant_denied_clears_active_run_for_immediate_retry() {
        struct DenyFirstThenAllowPolicy {
            denied_once: StdAtomicBool,
        }

        #[async_trait::async_trait]
        impl DivePolicy for DenyFirstThenAllowPolicy {
            async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
                if !self.denied_once.swap(true, Ordering::SeqCst) {
                    return Err(PolicyError::Denied);
                }
                Ok(Lease {
                    lease_id: "dl_retry".into(),
                    run_id: req.run_id.clone(),
                    target: req.target,
                    expires_at_ms: 9_999_999_999_999,
                })
            }

            fn lease_alive(&self, _lease: &Lease) -> bool {
                true
            }

            fn assess(
                &self,
                _cmd: &sovereign_dive::Command,
                _t: Option<&AxElement>,
                _o: &Observation,
            ) -> GateVerdict {
                GateVerdict::Allow
            }

            async fn confirm_action(
                &self,
                _l: &Lease,
                _c: &sovereign_dive::Command,
                _r: &str,
            ) -> bool {
                true
            }

            fn revoke(&self, _l: &Lease, _r: RevokeReason) {}
        }

        let release = Arc::new(StdAtomicBool::new(false));
        let rt = Arc::new(DiveRuntime {
            api: DiveApiState::default(),
            speech_gate: Arc::new(VoiceSpeechGate::new()),
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: DiveConfig {
                enabled: true,
                ..Default::default()
            },
            voice_cfg: VoiceConfig::default(),
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(Arc::new(StubVlm {
                release: release.clone(),
            }) as Arc<dyn DiveVlm>),
            voice: None,
            voice_error: None,
            tts: None,
            tts_error: None,
            desktop: Mutex::new(Some(Ok(Arc::new(FakeDesktop::default_fixture())))),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: Some(Arc::new(DenyFirstThenAllowPolicy {
                denied_once: StdAtomicBool::new(false),
            })),
            test_target: Some((Target::new(4242, 9999, 0x1000), "Notepad".into())),
        });

        let req = || StartDiveRunRequest {
            task: "scroll down".into(),
            mode: Some("dry_run".into()),
            target_app: Some("Notepad".into()),
            target_hwnd: Some(0x1000),
            source: "text".into(),
            tts_muted: false,
        };

        let first = post_dive_runs_inner(&rt, &admin_ctx(), req()).await;
        assert_eq!(first.status(), StatusCode::FORBIDDEN);
        assert!(
            rt.api.active_run_id().is_none(),
            "active_run must be cleared synchronously on grant denial"
        );

        let retry = post_dive_runs_inner(&rt, &admin_ctx(), req()).await;
        assert_eq!(
            retry.status(),
            StatusCode::CREATED,
            "immediate retry after dive_denied must succeed without 409 run_active"
        );

        if let Some(run_id) = rt.api.active_run_id() {
            let _ = post_dive_stop_inner(&rt, &admin_ctx(), run_id, None).await;
        }
        release.store(true, Ordering::SeqCst);
    }

    #[tokio::test]
    async fn grant_timeout_clears_active_run_for_immediate_retry() {
        struct TimeoutFirstThenAllowPolicy {
            timed_out_once: StdAtomicBool,
        }

        #[async_trait::async_trait]
        impl DivePolicy for TimeoutFirstThenAllowPolicy {
            async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
                if !self.timed_out_once.swap(true, Ordering::SeqCst) {
                    return Err(PolicyError::TimedOut);
                }
                Ok(Lease {
                    lease_id: "dl_retry_timeout".into(),
                    run_id: req.run_id.clone(),
                    target: req.target,
                    expires_at_ms: 9_999_999_999_999,
                })
            }

            fn lease_alive(&self, _lease: &Lease) -> bool {
                true
            }

            fn assess(
                &self,
                _cmd: &sovereign_dive::Command,
                _t: Option<&AxElement>,
                _o: &Observation,
            ) -> GateVerdict {
                GateVerdict::Allow
            }

            async fn confirm_action(
                &self,
                _l: &Lease,
                _c: &sovereign_dive::Command,
                _r: &str,
            ) -> bool {
                true
            }

            fn revoke(&self, _l: &Lease, _r: RevokeReason) {}
        }

        let release = Arc::new(StdAtomicBool::new(false));
        let rt = Arc::new(DiveRuntime {
            api: DiveApiState::default(),
            speech_gate: Arc::new(VoiceSpeechGate::new()),
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: DiveConfig {
                enabled: true,
                ..Default::default()
            },
            voice_cfg: VoiceConfig::default(),
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(Arc::new(StubVlm {
                release: release.clone(),
            }) as Arc<dyn DiveVlm>),
            voice: None,
            voice_error: None,
            tts: None,
            tts_error: None,
            desktop: Mutex::new(Some(Ok(Arc::new(FakeDesktop::default_fixture())))),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: Some(Arc::new(TimeoutFirstThenAllowPolicy {
                timed_out_once: StdAtomicBool::new(false),
            })),
            test_target: Some((Target::new(4242, 9999, 0x1000), "Notepad".into())),
        });

        let req = || StartDiveRunRequest {
            task: "scroll down".into(),
            mode: Some("dry_run".into()),
            target_app: Some("Notepad".into()),
            target_hwnd: Some(0x1000),
            source: "text".into(),
            tts_muted: false,
        };

        let first = post_dive_runs_inner(&rt, &admin_ctx(), req()).await;
        assert_eq!(first.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(first.into_body(), 16_384).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"]["code"], "dive_approval_timeout");
        assert!(
            rt.api.active_run_id().is_none(),
            "active_run must be cleared synchronously on grant timeout"
        );

        let retry = post_dive_runs_inner(&rt, &admin_ctx(), req()).await;
        assert_eq!(
            retry.status(),
            StatusCode::CREATED,
            "immediate retry after dive_approval_timeout must succeed without 409 run_active"
        );

        if let Some(run_id) = rt.api.active_run_id() {
            let _ = post_dive_stop_inner(&rt, &admin_ctx(), run_id, None).await;
        }
        release.store(true, Ordering::SeqCst);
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
                tts_muted: false,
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
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let stopped = post_dive_stop_inner(&rt, &admin_ctx(), run_id, None).await;
        assert_eq!(stopped.status(), StatusCode::OK);
        assert!(rt.api.active_run_id().is_none());
        for _ in 0..50 {
            if rt.api.replay_after(0).len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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

    #[test]
    fn windows_endpoint_rejects_non_loopback_and_non_admin() {
        let rt = test_runtime(true, false);
        assert_eq!(get_dive_windows_inner(&rt, &lan_ctx()).status(), StatusCode::FORBIDDEN);
        assert_eq!(get_dive_windows_inner(&rt, &user_ctx()).status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn is_maos_exe_matches_only_desktop_and_daemon() {
        assert!(is_maos_exe("maos-sovereign-desktop.exe"));
        assert!(is_maos_exe("MAOS-SOVEREIGN-DESKTOP"));
        assert!(is_maos_exe("sovereign.exe"));
        assert!(is_maos_exe("sovereign"));
        assert!(!is_maos_exe("notepad.exe"));
        assert!(!is_maos_exe("sovereign-notes.exe"));
    }

    #[tokio::test]
    async fn real_policy_publishes_confirm_event_with_approval_hub_id_and_grants_lease() {
        let release = Arc::new(StdAtomicBool::new(true));
        let rt = Arc::new(DiveRuntime {
            api: DiveApiState::default(),
            speech_gate: Arc::new(VoiceSpeechGate::new()),
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: DiveConfig {
                enabled: true,
                ..Default::default()
            },
            voice_cfg: VoiceConfig::default(),
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(Arc::new(StubVlm { release }) as Arc<dyn DiveVlm>),
            voice: None,
            voice_error: None,
            tts: None,
            tts_error: None,
            desktop: Mutex::new(Some(Ok(Arc::new(FakeDesktop::default_fixture())))),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: None,
            test_target: Some((Target::new(4242, 9999, 0x1000), "notepad.exe".into())),
        });

        let rt_approver = rt.clone();
        let approver = tokio::spawn(async move {
            for _ in 0..100 {
                let events = rt_approver.api.replay_after(0);
                if let Some(ev) = events.into_iter().find_map(|s| match s.event {
                    DiveSseEvent::DiveConfirm(c) => Some(c),
                    _ => None,
                }) {
                    assert_eq!(ev.scope, "run");
                    assert!(ev.approval_id.starts_with("da_"), "expected real da_ id, got {}", ev.approval_id);
                    assert!(!ev.allow_always);
                    let resolved = rt_approver.hub.resolve(&ev.approval_id, true).unwrap();
                    assert!(resolved, "confirm_sink approval_id must exist in ApprovalHub");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("expected dive_confirm SSE event from real SovereignDivePolicy");
        });

        let resp = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "scroll down".into(),
                mode: Some("dry_run".into()),
                target_app: Some("notepad.exe".into()),
                target_hwnd: Some(0x1000),
                source: "island".into(),
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        approver.await.unwrap();
    }

    #[test]
    fn clear_active_run_only_clears_matching_id() {
        let api = DiveApiState::default();
        *api.active_run.lock().unwrap() = Some(ActiveRunState {
            run_id: "dv_one".into(),
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_signal: None,
        });
        api.clear_active_run("dv_other");
        assert_eq!(api.active_run_id().as_deref(), Some("dv_one"));
        api.clear_active_run("dv_one");
        assert!(api.active_run_id().is_none());
    }

    #[test]
    fn fresh_sse_connect_skips_completed_runs_and_stale_captions() {
        let api = DiveApiState::default();
        api.publish(DiveSseEvent::DiveCaption(
            sovereign_agent::dive::events::DiveCaptionEvent {
                session_id: "vs_old".into(),
                text: "you".into(),
                is_final: true,
                engine: "whisper".into(),
                confidence: None,
                ts: "2026-12-20T00:00:00Z".into(),
            },
        ));
        api.publish(DiveSseEvent::DiveDone(
            sovereign_agent::dive::events::DiveDoneEvent {
                run_id: "dv_old".into(),
                status: "done".into(),
                model_claim: "done".into(),
                model_summary: Some("old".into()),
                verified: None,
                verify_reason: None,
                turns: 1,
                elapsed_ms: 10,
                model_swaps: 0,
                ts: "2026-12-20T00:00:01Z".into(),
            },
        ));
        assert!(api.replay_for_connect(None).is_empty());
        assert_eq!(api.replay_for_connect(Some(0)).len(), 2);

        *api.active_run.lock().unwrap() = Some(ActiveRunState {
            run_id: "dv_live".into(),
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_signal: None,
        });
        api.publish(DiveSseEvent::DiveState(
            sovereign_agent::dive::events::DiveStateEvent {
                run_id: Some("dv_live".into()),
                state: "working".into(),
                mode: "dry_run".into(),
                target_app: Some("Notepad".into()),
                turn: 1,
                max_turns: 8,
                lease_expires_at: None,
                reason: None,
                ts: "2026-12-20T00:00:02Z".into(),
            },
        ));
        let fresh = api.replay_for_connect(None);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].event.event_name(), "dive_state");
    }

    struct MockTtsSpeaker {
        spoken: Mutex<Vec<String>>,
    }

    impl MockTtsSpeaker {
        fn new() -> Self {
            Self {
                spoken: Mutex::new(Vec::new()),
            }
        }

        fn take_spoken(&self) -> Vec<String> {
            std::mem::take(&mut *self.spoken.lock().unwrap())
        }
    }

    impl TtsSpeaker for MockTtsSpeaker {
        fn speak(&self, text: String) {
            self.spoken.lock().unwrap().push(text);
        }

        fn stop(&self) {}

        fn voice(&self) -> &str {
            "af_heart"
        }
    }

    struct ScriptedApiVlm {
        turns: Mutex<VecDeque<String>>,
    }

    impl ScriptedApiVlm {
        fn new(turns: Vec<&str>) -> Self {
            Self {
                turns: Mutex::new(turns.into_iter().map(str::to_owned).collect()),
            }
        }
    }

    #[async_trait::async_trait]
    impl DiveVlm for ScriptedApiVlm {
        async fn complete_turn(&self, _input: TurnInput) -> DiveResult<TurnOutput> {
            let text = self
                .turns
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "done \"Finished cleanly\"".to_owned());
            Ok(TurnOutput {
                text,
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
                reason: "verified".into(),
            })
        }
    }

    fn runtime_with_mock_tts(vlm: Arc<dyn DiveVlm>, tts: Arc<MockTtsSpeaker>) -> Arc<DiveRuntime> {
        Arc::new(DiveRuntime {
            api: DiveApiState::default(),
            speech_gate: Arc::new(VoiceSpeechGate::new()),
            session: Arc::new(Mutex::new(DiveSessionState::default())),
            dive_cfg: DiveConfig {
                enabled: true,
                ..Default::default()
            },
            voice_cfg: VoiceConfig {
                tts_enabled: true,
                ..Default::default()
            },
            hub: Arc::new(ApprovalHub::new()),
            audit: None,
            vlm: Some(vlm),
            voice: None,
            voice_error: None,
            tts: Some(tts),
            tts_error: None,
            desktop: Mutex::new(Some(Ok(Arc::new(FakeDesktop::default_fixture())))),
            #[cfg(windows)]
            win_desktop: OnceLock::new(),
            policy_override: Some(Arc::new(StubPolicy { deny_grant: false })),
            test_target: Some((Target::new(4242, 9999, 0x1000), "Notepad.exe".into())),
        })
    }

    async fn wait_for_run_idle(rt: &Arc<DiveRuntime>) {
        for _ in 0..200 {
            if rt.api.active_run_id().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("dive run did not complete in time");
    }

    #[tokio::test]
    async fn voice_source_triggers_sanitized_tts_and_non_voice_stays_silent() {
        let tts = Arc::new(MockTtsSpeaker::new());

        // Non-voice sources ("island", "text", "cli") must NEVER trigger TTS.
        for src in ["island", "text", "cli"] {
            let vlm = Arc::new(ScriptedApiVlm::new(vec!["done \"Saved the document\""]));
            let rt = runtime_with_mock_tts(vlm, tts.clone());
            let resp = post_dive_runs_inner(
                &rt,
                &admin_ctx(),
                StartDiveRunRequest {
                    task: "save document".into(),
                    mode: Some("background".into()),
                    target_app: Some("Notepad".into()),
                    target_hwnd: Some(0x1000),
                    source: src.into(),
                    tts_muted: false,
                },
            )
            .await;
            assert_eq!(resp.status(), StatusCode::CREATED);
            wait_for_run_idle(&rt).await;
            assert!(
                tts.take_spoken().is_empty(),
                "source={src} must stay silent"
            );
        }

        // Voice source ("voice") triggers TTS with sanitized outcome summary.
        let vlm = Arc::new(ScriptedApiVlm::new(vec!["done \"Arranged the open tabs\""]));
        let rt = runtime_with_mock_tts(vlm, tts.clone());
        let resp = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "arrange the open tabs".into(),
                mode: Some("background".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "voice".into(),
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        wait_for_run_idle(&rt).await;
        let spoken = tts.take_spoken();
        assert_eq!(spoken, vec!["Arranged the open tabs".to_string()]);
    }

    #[tokio::test]
    async fn voice_tts_never_speaks_typed_text_or_secrets() {
        let tts = Arc::new(MockTtsSpeaker::new());

        // 1. Run with typed input -> must fall back to structural phrase, never speak typed text.
        let vlm_typed = Arc::new(ScriptedApiVlm::new(vec![
            r#"type #5 "my pin 4829""#,
            r#"done "Typed my pin 4829 in editor""#,
        ]));
        let rt_typed = runtime_with_mock_tts(vlm_typed, tts.clone());
        let resp = post_dive_runs_inner(
            &rt_typed,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "enter pin".into(),
                mode: Some("background".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "voice".into(),
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        wait_for_run_idle(&rt_typed).await;
        let spoken = tts.take_spoken();
        assert_eq!(spoken, vec!["Finished in Notepad.".to_string()]);
        assert!(!spoken[0].contains("4829"));

        // 2. Secret in model_summary -> must fall back to structural phrase, never speak secret.
        let vlm_secret = Arc::new(ScriptedApiVlm::new(vec![
            r#"done "Authenticated with sk-testsecret1234567890abcdef""#,
        ]));
        let rt_secret = runtime_with_mock_tts(vlm_secret, tts.clone());
        let resp2 = post_dive_runs_inner(
            &rt_secret,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "check key".into(),
                mode: Some("background".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "voice".into(),
                tts_muted: false,
            },
        )
        .await;
        assert_eq!(resp2.status(), StatusCode::CREATED);
        wait_for_run_idle(&rt_secret).await;
        let spoken2 = tts.take_spoken();
        assert_eq!(spoken2, vec!["Finished in Notepad.".to_string()]);
        assert!(!spoken2[0].contains("sk-testsecret"));
    }

    #[tokio::test]
    async fn voice_source_with_tts_muted_stays_silent() {
        let tts = Arc::new(MockTtsSpeaker::new());
        let vlm = Arc::new(ScriptedApiVlm::new(vec!["done \"Saved the document\""]));
        let rt = runtime_with_mock_tts(vlm, tts.clone());
        let resp = post_dive_runs_inner(
            &rt,
            &admin_ctx(),
            StartDiveRunRequest {
                task: "save document".into(),
                mode: Some("background".into()),
                target_app: Some("Notepad".into()),
                target_hwnd: Some(0x1000),
                source: "voice".into(),
                tts_muted: true,
            },
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        wait_for_run_idle(&rt).await;
        assert!(
            tts.take_spoken().is_empty(),
            "tts_muted=true must suppress Paradee TTS even on source=voice"
        );
    }

    #[tokio::test]
    async fn dive_status_reports_tts_fields() {
        let tts = Arc::new(MockTtsSpeaker::new());
        let vlm = Arc::new(ScriptedApiVlm::new(vec![]));
        let rt = runtime_with_mock_tts(vlm, tts);
        let resp = get_dive_status_inner(&rt, &admin_ctx());
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 16_384).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["tts_enabled"], true);
        assert_eq!(json["tts_voice"], "af_heart");
        assert!(json["tts_error"].is_null());
        assert!(json["last_target_app"].is_null());
        assert_eq!(json["session_steps"], json!([]));
    }

    #[tokio::test]
    async fn dive_session_tracks_continuous_steps_and_reset_requires_owner() {
        let tts = Arc::new(MockTtsSpeaker::new());
        let vlm = Arc::new(ScriptedApiVlm::new(vec![]));
        let rt = runtime_with_mock_tts(vlm, tts);
        rt.session.lock().unwrap().record(
            Target::new(100, 1000, 0x2000),
            "CalculatorApp.exe".into(),
            Some("Opened calculator".into()),
        );

        let status = get_dive_status_inner(&rt, &admin_ctx());
        assert_eq!(status.status(), StatusCode::OK);
        let body = axum::body::to_bytes(status.into_body(), 16_384).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["last_target_app"], "CalculatorApp.exe");
        assert_eq!(json["last_target_hwnd"], 0x2000);
        assert_eq!(json["session_steps"], json!(["Opened calculator"]));

        // Non-loopback caller cannot reset Dive session (R4).
        let remote = PeerAndCaller {
            peer: Some("192.168.1.50:55555".parse().unwrap()),
            caller: Some(Caller::workstation_admin()),
        };
        assert_eq!(
            post_dive_session_reset_inner(&rt, &remote).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_dive_session_reset_inner(&rt, &admin_ctx()).status(),
            StatusCode::OK
        );
        let s = rt.session.lock().unwrap();
        assert!(s.last_target.is_none());
        assert!(s.steps.is_empty());
    }
}
