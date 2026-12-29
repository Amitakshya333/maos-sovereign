//! Code workspace API client (`code_api.rs`): sessions, files, search, optimistic-locked
//! editor read/save, SSE message & replay streams (preserving `id:` seq), cancel, and PTY.

use super::{
    drive_sse_frames, encode_path_segment, encode_query_component, ApiResult, DaemonClient,
    SseFrame,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

fn deserialize_null_string<'de, D>(de: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(de)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeConfigInfo {
    pub enabled: bool,
    #[serde(default, deserialize_with = "deserialize_null_string")]
    pub repo_root: String,
    pub context_window: u32,
    #[serde(default)]
    pub is_admin: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSessionInfo {
    pub session_id: String,
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub pinned_file: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeFilesResponse {
    pub session_id: String,
    pub repo_root: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub entries: Vec<String>,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSearchMatch {
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSearchResult {
    #[serde(default)]
    pub matches: Vec<CodeSearchMatch>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeFileReadResult {
    pub path: String,
    pub content: String,
    pub sha256: String,
    pub size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveCodeFileRequest {
    pub path: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeFileSaveResult {
    pub ok: bool,
    pub path: String,
    pub sha256: String,
    pub size: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeMessageRequest {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default)]
    pub enable_thinking: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeStreamEvent {
    pub seq: Option<i64>,
    pub event: String,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodeStreamUpdate {
    Event(CodeStreamEvent),
    Error { code: String, message: String },
    StreamEnded,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreatePtyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodePtyCreated {
    pub pty_id: String,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CodeSessionsEnvelope {
    #[serde(default)]
    sessions: Vec<CodeSessionInfo>,
}

pub fn decode_code_frame(frame: &SseFrame) -> Option<CodeStreamUpdate> {
    let data: Value = serde_json::from_str(&frame.data).ok()?;
    Some(CodeStreamUpdate::Event(CodeStreamEvent {
        seq: frame.id.or_else(|| data.get("seq").and_then(Value::as_i64)),
        event: frame.event.clone(),
        data,
    }))
}

fn is_code_terminal(update: &CodeStreamUpdate) -> bool {
    match update {
        CodeStreamUpdate::Error { .. } | CodeStreamUpdate::StreamEnded => true,
        CodeStreamUpdate::Event(ev) => matches!(
            ev.event.as_str(),
            "code.turn.completed" | "code.error" | "done" | "error"
        ),
    }
}

impl DaemonClient {
    pub async fn code_config(&self) -> ApiResult<Option<CodeConfigInfo>> {
        match self
            .get_json::<CodeConfigInfo>("/api/code/config", true)
            .await
        {
            Ok(cfg) => Ok(Some(cfg)),
            Err(err) if err.is_code_disabled() || err.is_not_found() => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub async fn list_code_sessions(&self) -> ApiResult<Vec<CodeSessionInfo>> {
        let env: CodeSessionsEnvelope = self.get_json("/api/code/sessions", true).await?;
        Ok(env.sessions)
    }

    pub async fn create_code_session(&self, workspace: Option<&str>) -> ApiResult<CodeSessionInfo> {
        let body = match workspace.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ws) => json!({ "workspace": ws }),
            None => json!({}),
        };
        self.post_json("/api/code/sessions", &body).await
    }

    pub async fn get_code_session(&self, session_id: &str) -> ApiResult<CodeSessionInfo> {
        let path = format!("/api/code/sessions/{}", encode_path_segment(session_id));
        self.get_json(&path, true).await
    }

    pub async fn list_code_files(
        &self,
        session_id: &str,
        rel_dir: Option<&str>,
        depth: Option<usize>,
    ) -> ApiResult<CodeFilesResponse> {
        let mut parts = Vec::new();
        if let Some(d) = rel_dir.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("path={}", encode_query_component(d)));
        }
        if let Some(dp) = depth {
            parts.push(format!("depth={}", dp.clamp(1, 3)));
        }
        let base = format!(
            "/api/code/sessions/{}/files",
            encode_path_segment(session_id)
        );
        let path = if parts.is_empty() {
            base
        } else {
            format!("{base}?{}", parts.join("&"))
        };
        self.get_json(&path, true).await
    }

    pub async fn search_code(
        &self,
        session_id: &str,
        query: &str,
        case_sensitive: bool,
    ) -> ApiResult<CodeSearchResult> {
        let path = format!(
            "/api/code/sessions/{}/search?q={}&case_sensitive={}",
            encode_path_segment(session_id),
            encode_query_component(query),
            if case_sensitive { "true" } else { "false" }
        );
        self.get_json(&path, true).await
    }

    pub async fn get_code_file(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> ApiResult<CodeFileReadResult> {
        let path = format!(
            "/api/code/sessions/{}/file?path={}",
            encode_path_segment(session_id),
            encode_query_component(rel_path)
        );
        self.get_json(&path, true).await
    }

    pub async fn save_code_file(
        &self,
        session_id: &str,
        req: &SaveCodeFileRequest,
    ) -> ApiResult<CodeFileSaveResult> {
        let path = format!(
            "/api/code/sessions/{}/file",
            encode_path_segment(session_id)
        );
        self.put_json(&path, req).await
    }

    pub async fn cancel_code_session(&self, session_id: &str) -> ApiResult<()> {
        let path = format!(
            "/api/code/sessions/{}/cancel",
            encode_path_segment(session_id)
        );
        self.send_no_content(Method::POST, &path, Option::<&Value>::None)
            .await
    }

    pub async fn stream_code_message(
        &self,
        session_id: &str,
        req: &CodeMessageRequest,
        tx: mpsc::UnboundedSender<CodeStreamUpdate>,
    ) -> i64 {
        let path = format!(
            "/api/code/sessions/{}/messages",
            encode_path_segment(session_id)
        );
        let resp = match self.open_sse(Method::POST, &path, Some(req), None).await {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(CodeStreamUpdate::Error {
                    code: err.code,
                    message: err.message,
                });
                return 0;
            }
        };
        drive_sse_frames(
            resp,
            0,
            decode_code_frame,
            is_code_terminal,
            |msg| CodeStreamUpdate::Error {
                code: "stream_error".to_owned(),
                message: msg,
            },
            Some(CodeStreamUpdate::StreamEnded),
            &tx,
        )
        .await
    }

    pub async fn stream_code_events(
        &self,
        session_id: &str,
        after: i64,
        tx: mpsc::UnboundedSender<CodeStreamUpdate>,
    ) -> i64 {
        let path = format!(
            "/api/code/sessions/{}/events?after={}",
            encode_path_segment(session_id),
            after.max(0)
        );
        let resp = match self
            .open_sse(Method::GET, &path, Option::<&Value>::None, Some(after))
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(CodeStreamUpdate::Error {
                    code: err.code,
                    message: err.message,
                });
                return after;
            }
        };
        drive_sse_frames(
            resp,
            after,
            decode_code_frame,
            is_code_terminal,
            |msg| CodeStreamUpdate::Error {
                code: "stream_error".to_owned(),
                message: msg,
            },
            Some(CodeStreamUpdate::StreamEnded),
            &tx,
        )
        .await
    }

    pub async fn create_code_pty(
        &self,
        session_id: &str,
        req: &CreatePtyRequest,
    ) -> ApiResult<CodePtyCreated> {
        let path = format!("/api/code/sessions/{}/pty", encode_path_segment(session_id));
        self.post_json(&path, req).await
    }

    pub async fn send_code_pty_input(
        &self,
        session_id: &str,
        pty_id: &str,
        data: &str,
    ) -> ApiResult<()> {
        let path = format!(
            "/api/code/sessions/{}/pty/{}/input",
            encode_path_segment(session_id),
            encode_path_segment(pty_id)
        );
        self.send_no_content(Method::POST, &path, Some(&json!({ "data": data })))
            .await
    }

    pub async fn resize_code_pty(
        &self,
        session_id: &str,
        pty_id: &str,
        cols: u16,
        rows: u16,
    ) -> ApiResult<()> {
        let path = format!(
            "/api/code/sessions/{}/pty/{}/resize",
            encode_path_segment(session_id),
            encode_path_segment(pty_id)
        );
        self.send_no_content(
            Method::POST,
            &path,
            Some(&json!({ "cols": cols, "rows": rows })),
        )
        .await
    }

    pub async fn close_code_pty(&self, session_id: &str, pty_id: &str) -> ApiResult<Value> {
        let path = format!(
            "/api/code/sessions/{}/pty/{}",
            encode_path_segment(session_id),
            encode_path_segment(pty_id)
        );
        self.delete_json(&path).await
    }
}
