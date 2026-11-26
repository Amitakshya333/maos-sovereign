use crate::bots::BotPublic;
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sovereign_ingest::{FailedFile, IngestWarning};
use sovereign_llm::ConfiguredModelInfo;
use sovereign_safety::AuditVerifyReport;
use sovereign_types::{
    ApprovalRequest, Artifact, AuditEvent, KbHit, ModelRole, NetStatus, SocketObservation, ToolCall,
};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthInfo {
    pub status: String,
    pub version: String,
    pub mode: String,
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

#[derive(Debug, Clone, PartialEq)]
pub enum ChatStreamUpdate {
    Token {
        delta: String,
    },
    ToolCall(ToolCall),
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

#[derive(Debug, Clone)]
pub struct DaemonSnapshot {
    pub health: Result<HealthInfo, String>,
    pub status: Result<DaemonStatusInfo, String>,
    pub bots: Result<Vec<BotPublic>, String>,
    pub models: Result<ModelsInfo, String>,
    pub kb_status: Result<KbStatusInfo, String>,
    pub approvals: Result<Vec<ApprovalRequest>, String>,
    pub artifacts: Result<Vec<Artifact>, String>,
    pub netmon: Result<NetmonInfo, String>,
    pub audit_events: Result<Vec<AuditEvent>, String>,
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
struct ApiErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

/// Percent-encode a single query parameter value safely without external URL dependencies.
pub fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(char::from(*byte));
        } else if *byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Incremental parser for `text/event-stream` (`event: ...\ndata: ...\n\n`).
#[derive(Debug, Default)]
pub struct SseFrameDecoder {
    byte_buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
}

impl SseFrameDecoder {
    pub fn push_chunk(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.byte_buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while let Some(pos) = self.byte_buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.byte_buf.drain(..=pos).collect();
            if line_bytes.ends_with(b"\n") {
                line_bytes.pop();
            }
            if line_bytes.ends_with(b"\r") {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            if let Some(frame) = self.process_line(&line) {
                frames.push(frame);
            }
        }
        frames
    }

    pub fn finish(&mut self) -> Vec<(String, String)> {
        let mut frames = Vec::new();
        if !self.byte_buf.is_empty() {
            let mut remaining = std::mem::take(&mut self.byte_buf);
            if remaining.ends_with(b"\r") {
                remaining.pop();
            }
            let line = String::from_utf8_lossy(&remaining).into_owned();
            if let Some(frame) = self.process_line(&line) {
                frames.push(frame);
            }
        }
        if let Some(frame) = self.flush_frame() {
            frames.push(frame);
        }
        frames
    }

    fn process_line(&mut self, line: &str) -> Option<(String, String)> {
        if line.is_empty() {
            return self.flush_frame();
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            self.event_name = Some(rest.trim_start().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(payload.to_owned());
        }
        None
    }

    fn flush_frame(&mut self) -> Option<(String, String)> {
        if self.data_lines.is_empty() && self.event_name.is_none() {
            return None;
        }
        let name = self
            .event_name
            .take()
            .unwrap_or_else(|| "message".to_owned());
        let data = std::mem::take(&mut self.data_lines).join("\n");
        if data.is_empty() {
            None
        } else {
            Some((name, data))
        }
    }
}

pub fn decode_sse_event(event: &str, data: &str) -> Option<ChatStreamUpdate> {
    let val: serde_json::Value = serde_json::from_str(data).ok()?;
    match event {
        "token" => {
            let delta = val.get("delta")?.as_str()?.to_owned();
            Some(ChatStreamUpdate::Token { delta })
        }
        "tool_call" => serde_json::from_value::<ToolCall>(val)
            .ok()
            .map(ChatStreamUpdate::ToolCall),
        "approval_required" => serde_json::from_value::<ApprovalRequest>(val)
            .ok()
            .map(ChatStreamUpdate::ApprovalRequired),
        "artifact" => serde_json::from_value::<Artifact>(val)
            .ok()
            .map(ChatStreamUpdate::Artifact),
        "done" => Some(ChatStreamUpdate::Done {
            summary: val
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned(),
            model_used: val
                .get("model_used")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_owned(),
            audit_seq: val.get("audit_seq").and_then(|v| v.as_u64()).unwrap_or(0),
        }),
        "error" => Some(ChatStreamUpdate::Error {
            code: val
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("error")
                .to_owned(),
            message: val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown SSE error")
                .to_owned(),
        }),
        _ => None,
    }
}

/// Async HTTP + SSE client for the MAOS Sovereign loopback/LAN daemon (`docs/API.md`).
#[derive(Clone)]
pub struct TuiDaemonClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
    stream_http: reqwest::Client,
}

impl TuiDaemonClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, String> {
        let base = base_url.into().trim().trim_end_matches('/').to_owned();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;
        let stream_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("failed to build SSE HTTP client: {e}"))?;
        Ok(Self {
            base_url: base,
            token: token.into().trim().to_owned(),
            http,
            stream_http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn has_token(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn set_token(&mut self, token: impl Into<String>) {
        self.token = token.into().trim().to_owned();
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        auth: bool,
    ) -> Result<T, String> {
        let mut req = self.http.get(self.url(path));
        if auth && !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        parse_json_response(resp, path).await
    }

    pub async fn fetch_health(&self) -> Result<HealthInfo, String> {
        self.get_json("/api/health", false).await
    }

    pub async fn fetch_status(&self) -> Result<DaemonStatusInfo, String> {
        self.get_json("/api/status", true).await
    }

    pub async fn fetch_bots(&self) -> Result<Vec<BotPublic>, String> {
        let env: BotsEnvelope = self.get_json("/api/bots", true).await?;
        Ok(env.bots)
    }

    pub async fn fetch_models(&self) -> Result<ModelsInfo, String> {
        self.get_json("/api/models", true).await
    }

    pub async fn fetch_kb_status(&self) -> Result<KbStatusInfo, String> {
        self.get_json("/api/kb/status", true).await
    }

    pub async fn search_kb(&self, query: &str, limit: usize) -> Result<Vec<KbHit>, String> {
        let path = format!(
            "/api/kb/search?q={}&limit={limit}",
            encode_query_component(query)
        );
        let env: KbSearchEnvelope = self.get_json(&path, true).await?;
        Ok(env.hits)
    }

    pub async fn ingest_kb(&self, path: &str) -> Result<IngestReportResponse, String> {
        let mut req = self
            .http
            .post(self.url("/api/kb/ingest"))
            .timeout(Duration::from_secs(120))
            .json(&serde_json::json!({ "path": path }));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("ingest request failed: {e}"))?;
        parse_json_response(resp, "/api/kb/ingest").await
    }

    pub async fn fetch_approvals(&self) -> Result<Vec<ApprovalRequest>, String> {
        let env: ApprovalsEnvelope = self.get_json("/api/approvals", true).await?;
        Ok(env.pending)
    }

    pub async fn decide_approval(&self, id: &str, allow: bool) -> Result<String, String> {
        let path = format!("/api/approvals/{}", encode_query_component(id));
        let mut req = self
            .http
            .post(self.url(&path))
            .json(&serde_json::json!({ "allow": allow }));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("approval request failed: {e}"))?;
        let val: serde_json::Value = parse_json_response(resp, &path).await?;
        Ok(val
            .get("decision")
            .and_then(|v| v.as_str())
            .unwrap_or(if allow { "allowed" } else { "denied" })
            .to_owned())
    }

    pub async fn fetch_artifacts(&self) -> Result<Vec<Artifact>, String> {
        let env: ArtifactsEnvelope = self.get_json("/api/artifacts", true).await?;
        Ok(env.artifacts)
    }

    pub async fn download_artifact(&self, id: &str) -> Result<DownloadedArtifact, String> {
        let path = format!("/api/artifacts/{}", encode_query_component(id));
        let mut req = self.http.get(self.url(&path));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("artifact download failed: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format_http_error(status, &path, &text));
        }
        let filename = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|h| h.to_str().ok())
            .and_then(parse_content_disposition_filename)
            .unwrap_or_else(|| format!("{id}.bin"));
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("artifact read failed: {e}"))?
            .to_vec();
        Ok(DownloadedArtifact { filename, bytes })
    }

    pub async fn fetch_netmon(&self) -> Result<NetmonInfo, String> {
        self.get_json("/api/netmon", true).await
    }

    pub async fn fetch_audit(&self, since: u64) -> Result<Vec<AuditEvent>, String> {
        let path = format!("/api/audit?since={since}");
        let env: AuditEnvelope = self.get_json(&path, true).await?;
        Ok(env.events)
    }

    pub async fn verify_audit(&self) -> Result<AuditVerifyReport, String> {
        self.get_json("/api/audit/verify", true).await
    }

    pub async fn fetch_snapshot(&self, audit_since: u64) -> DaemonSnapshot {
        let (health, status, bots, models, kb_status, approvals, artifacts, netmon, audit_events) = tokio::join!(
            self.fetch_health(),
            self.fetch_status(),
            self.fetch_bots(),
            self.fetch_models(),
            self.fetch_kb_status(),
            self.fetch_approvals(),
            self.fetch_artifacts(),
            self.fetch_netmon(),
            self.fetch_audit(audit_since),
        );
        DaemonSnapshot {
            health,
            status,
            bots,
            models,
            kb_status,
            approvals,
            artifacts,
            netmon,
            audit_events,
        }
    }

    /// Stream `POST /api/chat` SSE events into `tx`. Dropping/aborting the returned future
    /// closes the HTTP socket so the daemon cancels the agent run immediately.
    pub async fn stream_chat(
        &self,
        bot_id: &str,
        message: &str,
        attachments: &[String],
        tx: mpsc::UnboundedSender<ChatStreamUpdate>,
    ) {
        let mut req = self
            .stream_http
            .post(self.url("/api/chat"))
            .json(&serde_json::json!({
                "bot": bot_id,
                "message": message,
                "attachments": attachments,
            }));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.send(ChatStreamUpdate::Error {
                    code: "connection".to_owned(),
                    message: format!("failed sending chat request: {err}"),
                });
                return;
            }
        };

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let _ = tx.send(ChatStreamUpdate::Error {
                code: format!("http_{}", status.as_u16()),
                message: format_http_error(status, "/api/chat", &body),
            });
            return;
        }

        let mut decoder = SseFrameDecoder::default();
        let mut stream = resp.bytes_stream();
        let mut saw_terminal = false;

        while let Some(chunk_res) = stream.next().await {
            match chunk_res {
                Ok(bytes) => {
                    for (event_name, data) in decoder.push_chunk(&bytes) {
                        if let Some(ev) = decode_sse_event(&event_name, &data) {
                            if matches!(
                                ev,
                                ChatStreamUpdate::Done { .. } | ChatStreamUpdate::Error { .. }
                            ) {
                                saw_terminal = true;
                            }
                            if tx.send(ev).is_err() {
                                return;
                            }
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(ChatStreamUpdate::Error {
                        code: "stream_error".to_owned(),
                        message: format!("SSE stream read error: {err}"),
                    });
                    return;
                }
            }
        }

        for (event_name, data) in decoder.finish() {
            if let Some(ev) = decode_sse_event(&event_name, &data) {
                if matches!(
                    ev,
                    ChatStreamUpdate::Done { .. } | ChatStreamUpdate::Error { .. }
                ) {
                    saw_terminal = true;
                }
                if tx.send(ev).is_err() {
                    return;
                }
            }
        }

        if !saw_terminal {
            let _ = tx.send(ChatStreamUpdate::StreamEndedUnexpectedly);
        }
    }
}

async fn parse_json_response<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
    path: &str,
) -> Result<T, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("failed reading response body: {e}"))?;
    if !status.is_success() {
        return Err(format_http_error(status, path, &text));
    }
    serde_json::from_str::<T>(&text).map_err(|e| format!("invalid JSON from {path}: {e}"))
}

fn format_http_error(status: StatusCode, path: &str, body: &str) -> String {
    let detail = serde_json::from_str::<ApiErrorBody>(body)
        .ok()
        .and_then(|parsed| parsed.error.or(parsed.message))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                status
                    .canonical_reason()
                    .unwrap_or("request failed")
                    .to_owned()
            } else {
                trimmed.to_owned()
            }
        });

    if status == StatusCode::UNAUTHORIZED {
        return format!("401 Unauthorized: invalid or missing daemon token ({detail})");
    }
    if status == StatusCode::FORBIDDEN && path == "/api/kb/ingest" {
        return format!(
            "Ingestion blocked (403 Forbidden): path must sit inside workspace_root or [server].ingest_roots ({detail})"
        );
    }
    if status == StatusCode::CONFLICT && path == "/api/kb/ingest" {
        return "Another KB ingestion is already in progress (409 Busy); retry shortly.".to_owned();
    }
    format!("HTTP {}: {detail}", status.as_u16())
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(raw) = trimmed.strip_prefix("filename=") {
            let clean = raw.trim().trim_matches('"').trim_matches('\'');
            let safe: String = clean
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            if !safe.is_empty() {
                return Some(safe);
            }
        }
    }
    None
}
