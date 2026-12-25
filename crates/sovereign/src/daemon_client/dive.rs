//! MAOS Dive API client (`dive_api.rs`): status, target windows, session reset,
//! runs, stop, voice PTT start/stop, and SSE events with `Last-Event-ID` replay.

use super::{drive_sse_frames, encode_path_segment, ApiResult, DaemonClient, SseFrame};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveStatusResponse {
    pub enabled: bool,
    pub default_mode: String,
    pub voice_enabled: bool,
    #[serde(default)]
    pub voice_engine: String,
    #[serde(default)]
    pub voice_hotkey: String,
    #[serde(default)]
    pub voice_error: Option<String>,
    pub dive_available: bool,
    #[serde(default)]
    pub last_target_app: Option<String>,
    #[serde(default)]
    pub last_target_hwnd: Option<usize>,
    #[serde(default)]
    pub session_steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveTargetWindow {
    pub hwnd: usize,
    pub pid: u32,
    pub app: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiveCreateRunRequest {
    pub task: String,
    #[serde(default = "default_dive_mode")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_hwnd: Option<usize>,
    #[serde(default = "default_dive_source")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tts_muted: Option<bool>,
}

fn default_dive_mode() -> String {
    "dry_run".to_owned()
}

fn default_dive_source() -> String {
    "cli".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveCreateRunResponse {
    pub run_id: String,
    pub state: String,
    pub lease_id: String,
    pub lease_expires_at: String,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub resolved_target_app: Option<String>,
    #[serde(default)]
    pub resolved_target_hwnd: Option<usize>,
    #[serde(default)]
    pub auto_targeted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveStopRunResponse {
    pub run_id: String,
    pub stopped: bool,
    #[serde(default)]
    pub released_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveVoiceStartResponse {
    pub session_id: String,
    pub engine: String,
    pub hotkey: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiveVoiceStopResponse {
    pub session_id: String,
    pub final_text: String,
    pub rtf: f64,
    pub duration_ms: u64,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiveStreamEvent {
    pub seq: Option<i64>,
    pub event: String,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiveStreamUpdate {
    Event(DiveStreamEvent),
    Error { code: String, message: String },
    StreamEnded,
}

#[derive(Debug, Deserialize)]
struct DiveWindowsEnvelope {
    #[serde(default)]
    windows: Vec<DiveTargetWindow>,
}

pub fn decode_dive_frame(frame: &SseFrame) -> Option<DiveStreamUpdate> {
    let data: Value = serde_json::from_str(&frame.data).ok()?;
    Some(DiveStreamUpdate::Event(DiveStreamEvent {
        seq: frame.id,
        event: frame.event.clone(),
        data,
    }))
}

impl DaemonClient {
    pub async fn dive_status(&self) -> ApiResult<DiveStatusResponse> {
        self.get_json("/api/dive/status", true).await
    }

    pub async fn list_dive_windows(&self) -> ApiResult<Vec<DiveTargetWindow>> {
        let env: DiveWindowsEnvelope = self.get_json("/api/dive/windows", true).await?;
        Ok(env.windows)
    }

    pub async fn reset_dive_session(&self) -> ApiResult<Value> {
        self.post_json("/api/dive/session/reset", &json!({})).await
    }

    pub async fn create_dive_run(
        &self,
        req: &DiveCreateRunRequest,
    ) -> ApiResult<DiveCreateRunResponse> {
        self.post_json("/api/dive/runs", req).await
    }

    pub async fn stop_dive_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> ApiResult<DiveStopRunResponse> {
        let path = format!("/api/dive/runs/{}/stop", encode_path_segment(run_id));
        let body = match reason.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => json!({ "reason": r }),
            None => json!({}),
        };
        self.post_json(&path, &body).await
    }

    pub async fn start_dive_voice(&self, source: &str) -> ApiResult<DiveVoiceStartResponse> {
        self.post_json("/api/dive/voice/start", &json!({ "source": source }))
            .await
    }

    pub async fn stop_dive_voice(
        &self,
        session_id: Option<&str>,
        cancel: bool,
    ) -> ApiResult<DiveVoiceStopResponse> {
        let body = json!({
            "session_id": session_id,
            "cancel": cancel,
        });
        self.post_json("/api/dive/voice/stop", &body).await
    }

    /// Stream `/api/dive/events` with `Last-Event-ID` reconnect replay support.
    pub async fn stream_dive_events(
        &self,
        last_event_id: Option<i64>,
        tx: mpsc::UnboundedSender<DiveStreamUpdate>,
    ) -> i64 {
        let resp = match self
            .open_sse(
                Method::GET,
                "/api/dive/events",
                Option::<&Value>::None,
                last_event_id,
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(DiveStreamUpdate::Error {
                    code: err.code,
                    message: err.message,
                });
                return last_event_id.unwrap_or(0);
            }
        };
        drive_sse_frames(
            resp,
            last_event_id.unwrap_or(0),
            decode_dive_frame,
            |_| false,
            |msg| DiveStreamUpdate::Error {
                code: "stream_error".to_owned(),
                message: msg,
            },
            Some(DiveStreamUpdate::StreamEnded),
            &tx,
        )
        .await
    }
}
