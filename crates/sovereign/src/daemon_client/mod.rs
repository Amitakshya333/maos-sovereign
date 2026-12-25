//! Full-parity typed HTTP & SSE client for the local MAOS Sovereign daemon.
//!
//! Covers every route registered in `server.rs`, `ring_api.rs`, `vault_api.rs`,
//! `code_api.rs`, and `dive_api.rs` so both CLI and TUI frontends share one
//! audited loopback transport with lossless SSE `id:` sequence replay and `.no_proxy()`.

pub mod code;
pub mod core;
pub mod dive;
pub mod reconnect;
pub mod ring;
pub mod vault;

use crate::audit::AuditStore;
use crate::config::SovereignConfig;
use crate::server::{start_embedded_daemon, EmbeddedDaemon};
use crate::services::build_app_services;
use futures_util::StreamExt;
use reqwest::{Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sovereign_types::{Result as SovResult, SovereignError};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_PREVIEW_MAX_CHARS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub run_id: Option<String>,
}

impl ApiError {
    pub fn connection(message: impl Into<String>) -> Self {
        Self {
            status: 0,
            code: "connection".to_owned(),
            message: message.into(),
            run_id: None,
        }
    }

    pub fn decode(path: &str, err: impl fmt::Display) -> Self {
        Self {
            status: 0,
            code: "invalid_response".to_owned(),
            message: format!("invalid response from {path}: {err}"),
            run_id: None,
        }
    }

    pub fn from_http(status: StatusCode, path: &str, body: &str) -> Self {
        let mut code = format!("http_{}", status.as_u16());
        let mut message = String::new();
        let mut run_id = None;

        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) {
            if let Some(id) = parsed.get("run_id").and_then(|v| v.as_str()) {
                let t = id.trim();
                if !t.is_empty() {
                    run_id = Some(t.to_owned());
                }
            }
            if let Some(err_val) = parsed.get("error") {
                if let Some(s) = err_val.as_str() {
                    message = s.trim().to_owned();
                } else if let Some(obj) = err_val.as_object() {
                    if let Some(c) = obj.get("code").and_then(|v| v.as_str()) {
                        let t = c.trim();
                        if !t.is_empty() {
                            code = t.to_owned();
                        }
                    }
                    if let Some(m) = obj.get("message").and_then(|v| v.as_str()) {
                        message = m.trim().to_owned();
                    }
                }
            }
            if message.is_empty() {
                if let Some(m) = parsed.get("message").and_then(|v| v.as_str()) {
                    message = m.trim().to_owned();
                }
            }
            if code.starts_with("http_") {
                if let Some(c) = parsed.get("code").and_then(|v| v.as_str()) {
                    let t = c.trim();
                    if !t.is_empty() {
                        code = t.to_owned();
                    }
                }
            }
        }

        if message.is_empty() {
            let trimmed = body.trim();
            message = if trimmed.is_empty() {
                status
                    .canonical_reason()
                    .unwrap_or("request failed")
                    .to_owned()
            } else {
                trimmed.to_owned()
            };
        }

        if code.starts_with("http_") {
            if let Some((prefix, _)) = message.split_once(':') {
                let candidate = prefix.trim();
                if !candidate.is_empty()
                    && candidate.len() <= 48
                    && candidate
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    code = candidate.to_owned();
                }
            }
        }

        if status == StatusCode::UNAUTHORIZED {
            code = "unauthorized".to_owned();
        } else if status == StatusCode::FORBIDDEN && path == "/api/kb/ingest" {
            message = format!(
                "Ingestion blocked (403 Forbidden): path must sit inside workspace_root or [server].ingest_roots ({message})"
            );
        } else if status == StatusCode::CONFLICT && path == "/api/kb/ingest" {
            message =
                "Another KB ingestion is already in progress (409 Busy); retry shortly.".to_owned();
        }

        Self {
            status: status.as_u16(),
            code,
            message,
            run_id,
        }
    }

    pub const fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    pub const fn is_forbidden(&self) -> bool {
        self.status == 403
    }

    pub const fn is_not_found(&self) -> bool {
        self.status == 404
    }

    pub const fn is_conflict(&self) -> bool {
        self.status == 409
    }

    /// True for transient transport or server failures where SSE reconnect / retry makes sense.
    pub fn is_retryable(&self) -> bool {
        (self.status == 0 && self.code != "invalid_response")
            || matches!(self.status, 408 | 429 | 500 | 502 | 503 | 504)
    }

    pub fn is_ring_disabled(&self) -> bool {
        self.status == 404 && self.code == "ring_disabled"
    }

    pub fn is_code_disabled(&self) -> bool {
        self.status == 404 && self.code == "code_disabled"
    }

    pub fn is_vault_disabled(&self) -> bool {
        self.status == 503 && self.message.contains("vault disabled")
    }

    pub fn is_admin_required(&self) -> bool {
        self.status == 403 && self.message.to_ascii_lowercase().contains("admin required")
    }

    pub fn to_json_envelope(&self) -> crate::cli_output::JsonErrorEnvelope {
        crate::cli_output::JsonErrorEnvelope::new(
            self.code.clone(),
            self.message.clone(),
            (self.status != 0).then_some(self.status),
        )
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status > 0 {
            write!(f, "HTTP {} ({}): {}", self.status, self.code, self.message)
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseFrame {
    pub id: Option<i64>,
    pub event: String,
    pub data: String,
}

/// Incremental SSE parser preserving `id:`, `event:`, multi-line `data:`, and UTF-8 across chunks.
#[derive(Debug, Default)]
pub struct SseFrameDecoder {
    byte_buf: Vec<u8>,
    event_id: Option<i64>,
    event_name: Option<String>,
    data_lines: Vec<String>,
}

impl SseFrameDecoder {
    pub fn push_frames(&mut self, bytes: &[u8]) -> Vec<SseFrame> {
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

    pub fn finish_frames(&mut self) -> Vec<SseFrame> {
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

    pub fn push_chunk(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.push_frames(bytes)
            .into_iter()
            .map(|f| (f.event, f.data))
            .collect()
    }

    pub fn finish(&mut self) -> Vec<(String, String)> {
        self.finish_frames()
            .into_iter()
            .map(|f| (f.event, f.data))
            .collect()
    }

    fn process_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.flush_frame();
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            let trimmed = rest.trim();
            if let Ok(parsed) = trimmed.parse::<i64>() {
                self.event_id = Some(parsed);
            } else if trimmed.is_empty() {
                self.event_id = None;
            }
        } else if let Some(rest) = line.strip_prefix("event:") {
            self.event_name = Some(rest.trim_start().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(payload.to_owned());
        }
        None
    }

    fn flush_frame(&mut self) -> Option<SseFrame> {
        if self.data_lines.is_empty() && self.event_name.is_none() && self.event_id.is_none() {
            return None;
        }
        let id = self.event_id.take();
        let event = self
            .event_name
            .take()
            .unwrap_or_else(|| "message".to_owned());
        let data = std::mem::take(&mut self.data_lines).join("\n");
        if data.is_empty() {
            None
        } else {
            Some(SseFrame { id, event, data })
        }
    }
}

/// Percent-encode a URL path segment (RFC 3986 unreserved set; spaces become `%20`, never `+`).
pub fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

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

pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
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

#[derive(Debug, Clone, Default)]
pub struct ConnectionOptions {
    pub url: Option<String>,
    pub token: Option<String>,
    pub port: Option<u16>,
    pub connect_only: bool,
}

pub struct ConnectedDaemon {
    pub client: DaemonClient,
    pub embedded: Option<EmbeddedDaemon>,
}

pub fn resolve_bearer_token(cfg: &SovereignConfig, explicit: Option<&str>) -> String {
    let from_env = std::env::var("MAOS_SOVEREIGN_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let from_file = std::fs::read_to_string(cfg.token_path())
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(from_env)
        .or(from_file)
        .unwrap_or_default()
}

pub async fn connect_or_start(
    cfg: &SovereignConfig,
    opts: &ConnectionOptions,
) -> SovResult<ConnectedDaemon> {
    let token = resolve_bearer_token(cfg, opts.token.as_deref());
    if let Some(ref explicit_url) = opts.url {
        let client = DaemonClient::new(explicit_url, token)
            .map_err(|e| SovereignError::InvalidInput(e.to_string()))?;
        return Ok(ConnectedDaemon {
            client,
            embedded: None,
        });
    }

    let port = opts.port.unwrap_or(cfg.port);
    let candidate_url = format!("http://{}:{port}", cfg.bind_host);
    let probe = DaemonClient::new(&candidate_url, token.clone())
        .map_err(|e| SovereignError::Internal(e.to_string()))?;

    if opts.connect_only {
        return Ok(ConnectedDaemon {
            client: probe,
            embedded: None,
        });
    }

    if probe_existing(&probe)
        .await
        .map_err(SovereignError::Unavailable)?
    {
        return Ok(ConnectedDaemon {
            client: probe,
            embedded: None,
        });
    }

    let audit = Arc::new(AuditStore::open(&cfg.data_dir)?);
    let services = build_app_services(cfg, audit, None)?;
    let daemon = start_embedded_daemon(cfg.clone(), Some(port), services).await?;
    let client = DaemonClient::new(&daemon.base_url, &daemon.token)
        .map_err(|e| SovereignError::Internal(e.to_string()))?;
    Ok(ConnectedDaemon {
        client,
        embedded: Some(daemon),
    })
}

async fn probe_existing(probe: &DaemonClient) -> std::result::Result<bool, String> {
    match probe.fetch_health().await {
        Ok(_) => {}
        Err(err) if err.is_unauthorized() || err.is_forbidden() => {
            return Err(format!(
                "a daemon is already responding but rejected access; token authentication failed: {err}"
            ));
        }
        Err(_) => return Ok(false),
    }
    if !probe.has_token() {
        return Err(
            "a daemon is already running but no token is available; token authentication failed"
                .to_owned(),
        );
    }
    probe.fetch_status().await.map(|_| true).map_err(|err| {
        format!(
            "a daemon is already running but its status request failed; token authentication failed or the daemon is unavailable: {err}"
        )
    })
}

#[derive(Clone)]
pub struct DaemonClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
    stream_http: reqwest::Client,
}

impl DaemonClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> ApiResult<Self> {
        let trimmed = base_url.into().trim().trim_end_matches('/').to_owned();
        if trimmed.is_empty() {
            return Err(ApiError::connection("daemon URL must not be empty"));
        }
        let http = reqwest::Client::builder()
            .timeout(DEFAULT_HTTP_TIMEOUT)
            .no_proxy()
            .build()
            .map_err(|e| ApiError::connection(format!("failed building HTTP client: {e}")))?;
        let stream_http = reqwest::Client::builder()
            .connect_timeout(DEFAULT_STREAM_CONNECT_TIMEOUT)
            .no_proxy()
            .build()
            .map_err(|e| ApiError::connection(format!("failed building SSE client: {e}")))?;
        Ok(Self {
            base_url: trimmed,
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

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    pub(crate) fn req(&self, method: Method, path: &str, auth: bool) -> reqwest::RequestBuilder {
        let rb = self.http.request(method, self.url(path));
        if auth && !self.token.is_empty() {
            rb.bearer_auth(&self.token)
        } else {
            rb
        }
    }

    pub(crate) fn stream_req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let rb = self.stream_http.request(method, self.url(path));
        if !self.token.is_empty() {
            rb.bearer_auth(&self.token)
        } else {
            rb
        }
    }

    pub(crate) async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        auth: bool,
        body: Option<&impl Serialize>,
    ) -> ApiResult<T> {
        let mut rb = self.req(method, path, auth);
        if let Some(payload) = body {
            rb = rb.json(payload);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("{path} failed: {e}")))?;
        parse_json_response(resp, path).await
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, path: &str, auth: bool) -> ApiResult<T> {
        let resp = self
            .req(Method::GET, path, auth)
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("GET {path} failed: {e}")))?;
        parse_json_response(resp, path).await
    }

    pub(crate) async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> ApiResult<T> {
        self.send_json(Method::POST, path, true, Some(body)).await
    }

    pub(crate) async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let resp = self
            .req(Method::POST, path, true)
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("POST {path} failed: {e}")))?;
        parse_json_response(resp, path).await
    }

    pub(crate) async fn put_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> ApiResult<T> {
        self.send_json(Method::PUT, path, true, Some(body)).await
    }

    pub(crate) async fn patch_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> ApiResult<T> {
        self.send_json(Method::PATCH, path, true, Some(body)).await
    }

    pub(crate) async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let resp = self
            .req(Method::DELETE, path, true)
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("DELETE {path} failed: {e}")))?;
        parse_json_response(resp, path).await
    }

    pub(crate) async fn send_no_content(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> ApiResult<()> {
        let mut rb = self.req(method, path, true);
        if let Some(payload) = body {
            rb = rb.json(payload);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("{path} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::from_http(status, path, &text));
        }
        Ok(())
    }

    pub(crate) async fn open_sse(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
        last_event_id: Option<i64>,
    ) -> ApiResult<Response> {
        let mut rb = self.stream_req(method, path);
        if let Some(id) = last_event_id.filter(|&v| v > 0) {
            rb = rb.header("Last-Event-ID", id.to_string());
        }
        if let Some(payload) = body {
            rb = rb.json(payload);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| ApiError::connection(format!("SSE {path} failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::from_http(status, path, &text));
        }
        Ok(resp)
    }
}

pub(crate) async fn parse_json_response<T: DeserializeOwned>(
    resp: Response,
    path: &str,
) -> ApiResult<T> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| ApiError::connection(format!("failed reading response from {path}: {e}")))?;
    if !status.is_success() {
        return Err(ApiError::from_http(status, path, &text));
    }
    serde_json::from_str::<T>(&text).map_err(|e| ApiError::decode(path, e))
}

pub(crate) async fn drive_sse_frames<T, Dec, Term, ErrFn>(
    resp: Response,
    initial_last_seq: i64,
    decode: Dec,
    is_terminal: Term,
    make_stream_err: ErrFn,
    unexpected_end: Option<T>,
    tx: &mpsc::UnboundedSender<T>,
) -> i64
where
    Dec: Fn(&SseFrame) -> Option<T>,
    Term: Fn(&T) -> bool,
    ErrFn: Fn(String) -> T,
{
    let mut decoder = SseFrameDecoder::default();
    let mut stream = resp.bytes_stream();
    let mut last_seq = initial_last_seq;
    let mut saw_terminal = false;

    while let Some(chunk_res) = stream.next().await {
        match chunk_res {
            Ok(bytes) => {
                for frame in decoder.push_frames(&bytes) {
                    if let Some(seq) = frame.id {
                        last_seq = seq;
                    }
                    if let Some(ev) = decode(&frame) {
                        if is_terminal(&ev) {
                            saw_terminal = true;
                        }
                        if tx.send(ev).is_err() {
                            return last_seq;
                        }
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(make_stream_err(format!("SSE stream read error: {err}")));
                return last_seq;
            }
        }
    }

    for frame in decoder.finish_frames() {
        if let Some(seq) = frame.id {
            last_seq = seq;
        }
        if let Some(ev) = decode(&frame) {
            if is_terminal(&ev) {
                saw_terminal = true;
            }
            if tx.send(ev).is_err() {
                return last_seq;
            }
        }
    }

    if !saw_terminal {
        if let Some(end) = unexpected_end {
            let _ = tx.send(end);
        }
    }
    last_seq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_decoder_preserves_id_multiline_crlf_and_utf8_chunks() {
        let mut dec = SseFrameDecoder::default();
        let mut frames = Vec::new();
        let stream = ": keepalive\r\nid: 42\r\nevent: token\r\ndata: hello \u{25c8}\r\ndata: world\r\n\r\nevent: done\nid: 43\ndata: {\"ok\":true}";
        for chunk in stream.as_bytes().chunks(5) {
            frames.extend(dec.push_frames(chunk));
        }
        frames.extend(dec.finish_frames());
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0],
            SseFrame {
                id: Some(42),
                event: "token".to_owned(),
                data: "hello \u{25c8}\nworld".to_owned(),
            }
        );
        assert_eq!(
            frames[1],
            SseFrame {
                id: Some(43),
                event: "done".to_owned(),
                data: "{\"ok\":true}".to_owned(),
            }
        );
    }

    #[test]
    fn encode_path_segment_uses_percent20_and_escapes_delimiters() {
        assert_eq!(encode_path_segment("a b/c?d#e+f"), "a%20b%2Fc%3Fd%23e%2Bf");
        assert_eq!(encode_query_component("a b&c"), "a+b%26c");
    }

    #[test]
    fn api_error_parses_string_and_object_shapes() {
        let e1 = ApiError::from_http(
            StatusCode::NOT_FOUND,
            "/api/ring/config",
            r#"{"error":"ring_disabled: switched off"}"#,
        );
        assert!(e1.is_ring_disabled());
        assert_eq!(e1.code, "ring_disabled");

        let e2 = ApiError::from_http(
            StatusCode::CONFLICT,
            "/api/dive/runs",
            r#"{"error":{"code":"lease_active","message":"busy"},"run_id":"dr_1"}"#,
        );
        assert!(e2.is_conflict());
        assert_eq!(e2.code, "lease_active");
        assert_eq!(e2.run_id.as_deref(), Some("dr_1"));

        let e3 = ApiError::from_http(
            StatusCode::FORBIDDEN,
            "/api/code/config",
            r#"{"error":"forbidden: admin required"}"#,
        );
        assert!(e3.is_admin_required());
        assert!(!e3.is_retryable());
        assert!(ApiError::connection("reset").is_retryable());
        assert!(!ApiError::decode("/api/health", "bad json").is_retryable());
        for st in [
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
        ] {
            assert!(ApiError::from_http(st, "/api/health", "").is_retryable(), "{st}");
        }
        for st in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::CONFLICT,
        ] {
            assert!(!ApiError::from_http(st, "/api/health", "").is_retryable(), "{st}");
        }
    }
}
