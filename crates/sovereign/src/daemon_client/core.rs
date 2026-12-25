//! Core daemon API client (`server.rs`): health, status, bots, models, KB, audit,
//! netmon, chat sessions, streaming chat (incl. `thinking` & `x-chat-session-id`),
//! approvals (with Ring `edits` / `exclude_ops`), and artifacts (incl. bounded preview).

use super::{
    drive_sse_frames, encode_path_segment, encode_query_component,
    parse_content_disposition_filename, ApiError, ApiResult, DaemonClient, SseFrame,
    DEFAULT_PREVIEW_MAX_CHARS,
};
use crate::bots::BotPublic;
use crate::server::{ChatSessionDetail, ChatSessionSummary};
use futures_util::StreamExt;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sovereign_ingest::{FailedFile, IngestWarning};
use sovereign_llm::ConfiguredModelInfo;
use sovereign_safety::AuditVerifyReport;
use sovereign_types::{
    ApprovalRequest, Artifact, AuditEvent, KbHit, ModelRole, NetStatus, SocketObservation, ToolCall,
};
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthInfo {
    pub status: String,
    pub version: String,
    pub mode: String,
    #[serde(default)]
    pub instance_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatusInfo {
    pub model_resident: Option<String>,
    pub model_role: Option<ModelRole>,
    pub gpu_queue_depth: usize,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub net_status: NetStatus,
    pub audit_ok: bool,
    #[serde(default)]
    pub sandbox_tier: Option<String>,
    #[serde(default)]
    pub kb_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsInfo {
    pub models: Vec<ConfiguredModelInfo>,
    pub model_resident: Option<String>,
    pub model_role: Option<ModelRole>,
    pub gpu_queue_depth: usize,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadModelResponse {
    pub ok: bool,
    pub model: ConfiguredModelInfo,
    pub model_resident: Option<String>,
    pub model_role: Option<ModelRole>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KbStatusInfo {
    pub kb_mode: String,
    pub doc_count: usize,
    pub chunk_count: usize,
    pub vector_count: usize,
    pub requires_review_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestReportResponse {
    pub ok: bool,
    pub ingested_docs: usize,
    #[serde(default)]
    pub requires_review_count: usize,
    #[serde(default)]
    pub failed_files: Vec<FailedFile>,
    #[serde(default)]
    pub warnings: Vec<IngestWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetmonInfo {
    pub root_pid: u32,
    pub net_status: NetStatus,
    #[serde(default)]
    pub observations: Vec<SocketObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedArtifact {
    pub filename: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactPreview {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSessionsResponse {
    #[serde(default)]
    pub sessions: Vec<ChatSessionSummary>,
    #[serde(default)]
    pub persisted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatSessionPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncate_to_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatHistoryMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatStreamRequest {
    pub bot: String,
    pub message: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default)]
    pub enable_thinking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<ChatHistoryMessage>,
    #[serde(default)]
    pub temporary: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApprovalDecisionRequest {
    pub allow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_ops: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionResponse {
    pub ok: bool,
    pub id: String,
    pub decision: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    SessionAssigned {
        session_id: String,
    },
    Thinking {
        delta: String,
    },
    Token {
        delta: String,
    },
    ToolCall(ToolCall),
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        output: String,
    },
    ApprovalRequired(ApprovalRequest),
    Artifact(Artifact),
    Done {
        summary: String,
        model_used: String,
        audit_seq: u64,
    },
    Error {
        code: String,
        message: String,
    },
    StreamEndedUnexpectedly,
}

#[derive(Debug, Deserialize)]
struct BotsEnvelope {
    #[serde(default)]
    bots: Vec<BotPublic>,
}

#[derive(Debug, Deserialize)]
struct KbSearchEnvelope {
    #[serde(default)]
    hits: Vec<KbHit>,
}

#[derive(Debug, Deserialize)]
struct ApprovalsEnvelope {
    #[serde(default)]
    pending: Vec<ApprovalRequest>,
}

#[derive(Debug, Deserialize)]
struct ArtifactsEnvelope {
    #[serde(default)]
    artifacts: Vec<Artifact>,
}

#[derive(Debug, Deserialize)]
struct AuditEnvelope {
    #[serde(default)]
    events: Vec<AuditEvent>,
}

#[derive(Debug, Deserialize)]
struct ChatSessionEnvelope {
    session: ChatSessionDetail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteResponse {
    pub deleted: bool,
    pub id: String,
}

pub fn decode_chat_frame(frame: &SseFrame) -> Option<ChatEvent> {
    let val: Value = serde_json::from_str(&frame.data).ok()?;
    match frame.event.as_str() {
        "thinking" => Some(ChatEvent::Thinking {
            delta: val.get("delta")?.as_str()?.to_owned(),
        }),
        "token" => Some(ChatEvent::Token {
            delta: val.get("delta")?.as_str()?.to_owned(),
        }),
        "tool_call" => serde_json::from_value::<ToolCall>(val)
            .ok()
            .map(ChatEvent::ToolCall),
        "tool_result" => Some(ChatEvent::ToolResult {
            id: val
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            name: val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            ok: val.get("ok").and_then(Value::as_bool).unwrap_or(false),
            output: val
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }),
        "approval_required" => serde_json::from_value::<ApprovalRequest>(val)
            .ok()
            .map(ChatEvent::ApprovalRequired),
        "artifact" => serde_json::from_value::<Artifact>(val)
            .ok()
            .map(ChatEvent::Artifact),
        "done" => Some(ChatEvent::Done {
            summary: val
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            model_used: val
                .get("model_used")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            audit_seq: val.get("audit_seq").and_then(Value::as_u64).unwrap_or(0),
        }),
        "error" => Some(ChatEvent::Error {
            code: val
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_owned(),
            message: val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown SSE error")
                .to_owned(),
        }),
        _ => None,
    }
}

impl DaemonClient {
    pub async fn fetch_health(&self) -> ApiResult<HealthInfo> {
        self.get_json("/api/health", false).await
    }

    pub async fn fetch_status(&self) -> ApiResult<DaemonStatusInfo> {
        self.get_json("/api/status", true).await
    }

    pub async fn fetch_bots(&self) -> ApiResult<Vec<BotPublic>> {
        let env: BotsEnvelope = self.get_json("/api/bots", true).await?;
        Ok(env.bots)
    }

    pub async fn fetch_models(&self) -> ApiResult<ModelsInfo> {
        self.get_json("/api/models", true).await
    }

    pub async fn load_model(&self, model_id: &str) -> ApiResult<LoadModelResponse> {
        self.post_json("/api/models/load", &json!({ "model_id": model_id.trim() }))
            .await
    }

    pub async fn fetch_kb_status(&self) -> ApiResult<KbStatusInfo> {
        self.get_json("/api/kb/status", true).await
    }

    pub async fn search_kb(
        &self,
        query: &str,
        limit: usize,
        scope: Option<&str>,
    ) -> ApiResult<Vec<KbHit>> {
        let mut path = format!(
            "/api/kb/search?q={}&limit={}",
            encode_query_component(query),
            limit.clamp(1, 100)
        );
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            path.push_str("&scope=");
            path.push_str(&encode_query_component(sc));
        }
        let env: KbSearchEnvelope = self.get_json(&path, true).await?;
        Ok(env.hits)
    }

    pub async fn ingest_kb(&self, path: &str) -> ApiResult<IngestReportResponse> {
        self.post_json("/api/kb/ingest", &json!({ "path": path }))
            .await
    }

    pub async fn fetch_audit(&self, since: u64) -> ApiResult<Vec<AuditEvent>> {
        let path = format!("/api/audit?since={since}");
        let env: AuditEnvelope = self.get_json(&path, true).await?;
        Ok(env.events)
    }

    pub async fn verify_audit(&self) -> ApiResult<AuditVerifyReport> {
        self.get_json("/api/audit/verify", true).await
    }

    pub async fn fetch_netmon(&self) -> ApiResult<NetmonInfo> {
        self.get_json("/api/netmon", true).await
    }

    pub async fn list_chat_sessions(
        &self,
        q: Option<&str>,
        archived: Option<&str>,
    ) -> ApiResult<ChatSessionsResponse> {
        let mut parts = Vec::new();
        if let Some(query) = q.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("q={}", encode_query_component(query)));
        }
        if let Some(arch) = archived.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("archived={}", encode_query_component(arch)));
        }
        let path = if parts.is_empty() {
            "/api/chat/sessions".to_owned()
        } else {
            format!("/api/chat/sessions?{}", parts.join("&"))
        };
        self.get_json(&path, true).await
    }

    pub async fn get_chat_session(&self, id: &str) -> ApiResult<ChatSessionDetail> {
        let path = format!("/api/chat/sessions/{}", encode_path_segment(id));
        let env: ChatSessionEnvelope = self.get_json(&path, true).await?;
        Ok(env.session)
    }

    pub async fn patch_chat_session(
        &self,
        id: &str,
        patch: &ChatSessionPatch,
    ) -> ApiResult<ChatSessionDetail> {
        let path = format!("/api/chat/sessions/{}", encode_path_segment(id));
        let env: ChatSessionEnvelope = self.patch_json(&path, patch).await?;
        Ok(env.session)
    }

    pub async fn delete_chat_session(&self, id: &str) -> ApiResult<DeleteResponse> {
        let path = format!("/api/chat/sessions/{}", encode_path_segment(id));
        self.delete_json(&path).await
    }

    pub async fn stream_chat_request(
        &self,
        req: &ChatStreamRequest,
        tx: mpsc::UnboundedSender<ChatEvent>,
    ) {
        let resp = match self.open_sse(Method::POST, "/api/chat", Some(req), None).await {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(ChatEvent::Error {
                    code: err.code,
                    message: err.message,
                });
                return;
            }
        };
        if let Some(sid) = resp
            .headers()
            .get("x-chat-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if tx
                .send(ChatEvent::SessionAssigned {
                    session_id: sid.to_owned(),
                })
                .is_err()
            {
                return;
            }
        }
        drive_sse_frames(
            resp,
            0,
            decode_chat_frame,
            |ev| matches!(ev, ChatEvent::Done { .. } | ChatEvent::Error { .. }),
            |msg| ChatEvent::Error {
                code: "stream_error".to_owned(),
                message: msg,
            },
            Some(ChatEvent::StreamEndedUnexpectedly),
            &tx,
        )
        .await;
    }

    pub async fn fetch_approvals(&self) -> ApiResult<Vec<ApprovalRequest>> {
        let env: ApprovalsEnvelope = self.get_json("/api/approvals", true).await?;
        Ok(env.pending)
    }

    pub async fn decide_approval(
        &self,
        id: &str,
        decision: &ApprovalDecisionRequest,
    ) -> ApiResult<ApprovalDecisionResponse> {
        let path = format!("/api/approvals/{}", encode_path_segment(id));
        self.post_json(&path, decision).await
    }

    pub async fn fetch_artifacts(&self) -> ApiResult<Vec<Artifact>> {
        let env: ArtifactsEnvelope = self.get_json("/api/artifacts", true).await?;
        Ok(env.artifacts)
    }

    pub async fn download_artifact(&self, id: &str) -> ApiResult<DownloadedArtifact> {
        let path = format!("/api/artifacts/{}", encode_path_segment(id));
        let resp = self
            .req(Method::GET, &path, true)
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("GET {path} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::from_http(status, &path, &body));
        }
        let filename = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_disposition_filename)
            .unwrap_or_else(|| format!("{id}.bin"));
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ApiError::connection(format!("artifact read failed: {e}")))?
            .to_vec();
        Ok(DownloadedArtifact { filename, bytes })
    }

    /// Stream at most `max_chars` (or `max_chars * 4` UTF-8 bytes) of an artifact for safe terminal preview.
    pub async fn fetch_artifact_preview(
        &self,
        id: &str,
        max_chars: usize,
    ) -> ApiResult<ArtifactPreview> {
        let limit_chars = if max_chars == 0 {
            DEFAULT_PREVIEW_MAX_CHARS
        } else {
            max_chars
        };
        let limit_bytes = limit_chars.saturating_mul(4);
        let path = format!("/api/artifacts/{}", encode_path_segment(id));
        let resp = self
            .req(Method::GET, &path, true)
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("GET {path} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::from_http(status, &path, &body));
        }
        let mut collected = Vec::new();
        let mut truncated = false;
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res
                .map_err(|e| ApiError::connection(format!("artifact preview stream error: {e}")))?;
            let remaining = limit_bytes.saturating_sub(collected.len());
            if chunk.len() > remaining {
                collected.extend_from_slice(&chunk[..remaining]);
                truncated = true;
                break;
            }
            collected.extend_from_slice(&chunk);
            if collected.len() >= limit_bytes {
                truncated = true;
                break;
            }
        }
        let decoded = String::from_utf8_lossy(&collected).into_owned();
        if decoded.chars().count() > limit_chars {
            let clipped: String = decoded.chars().take(limit_chars).collect();
            Ok(ArtifactPreview {
                text: clipped,
                truncated: true,
            })
        } else {
            Ok(ArtifactPreview {
                text: decoded,
                truncated,
            })
        }
    }
}
