#![forbid(unsafe_code)]

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// Coarse request routing category (decided once per task by rules, never per step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Reasoning,
    Code,
    Vision,
}

/// Logical model role configured in `sovereign.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    Reasoning,
    Code,
    Vision,
}

impl From<TaskKind> for ModelRole {
    fn from(kind: TaskKind) -> Self {
        match kind {
            TaskKind::Reasoning => ModelRole::Reasoning,
            TaskKind::Code => ModelRole::Code,
            TaskKind::Vision => ModelRole::Vision,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl ChatMessage {
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Xlsx,
    Docx,
    Pptx,
    Png,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub kind: ArtifactKind,
    pub path: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub name: String,
    pub ok: bool,
    pub output: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool: String,
    pub args: serde_json::Value,
    pub risk: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub seq: u64,
    pub ts: String,
    pub event: serde_json::Value,
    pub prev_hash: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbDocInput {
    pub title: String,
    pub source_path: String,
    pub text: String,
    pub page: Option<u32>,
    #[serde(default)]
    pub requires_review: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KbHit {
    pub doc_id: String,
    pub chunk_id: String,
    pub text: String,
    pub score: f64,
    pub source_path: String,
    pub page: Option<u32>,
    #[serde(default)]
    pub requires_review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketObservation {
    pub pid: u32,
    pub protocol: String,
    pub local_addr: String,
    pub remote_addr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "detail", rename_all = "snake_case")]
pub enum NetStatus {
    Clean,
    LanScoped(Vec<SocketObservation>),
    Violation(Vec<SocketObservation>),
    MonitorError(String),
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SovereignError {
    #[error("service unavailable: {0}")]
    Unavailable(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("policy denied: {0}")]
    PolicyDenied(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, SovereignError>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrRegion {
    pub text: String,
    pub confidence: f32,
    pub bbox: [f32; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrOutput {
    pub full_text: String,
    pub regions: Vec<OcrRegion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XlsxSeriesSpec {
    pub name: String,
    pub category_col: u16,
    pub value_col: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XlsxChartSpec {
    pub title: String,
    pub chart_type: String,
    pub x_axis: String,
    pub y_axis: String,
    pub series: Vec<XlsxSeriesSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XlsxSpec {
    pub sheet_name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart: Option<XlsxChartSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableSpec {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocxSectionSpec {
    pub heading: String,
    pub paragraphs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCitation {
    pub source_path: String,
    pub page: Option<u32>,
    #[serde(default)]
    pub requires_review: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocxSpec {
    pub title: String,
    pub subtitle: Option<String>,
    pub sections: Vec<DocxSectionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceCitation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSlideSpec {
    pub title: String,
    pub bullets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxSpec {
    pub deck_title: String,
    pub slides: Vec<PptxSlideSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceCitation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxLimits {
    pub timeout_ms: u64,
    pub max_memory_mb: u32,
    pub max_output_bytes: usize,
    pub max_processes: u32,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 15_000,
            max_memory_mb: 512,
            max_output_bytes: 256 * 1024,
            max_processes: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub isolation_tier: String,
}

pub trait KbStore: Send + Sync {
    fn ingest_text(&self, doc: &KbDocInput) -> Result<String>;
    fn search(&self, query: &str, limit: usize) -> Result<Vec<KbHit>>;
}

pub trait OcrEngine: Send + Sync {
    fn extract_text(&self, image_path: &Path) -> Result<OcrOutput>;
}

#[async_trait]
pub trait VisionClient: Send + Sync {
    async fn describe_image(&self, path: &Path, prompt: &str) -> Result<String>;
}

pub trait OfficeWriter: Send + Sync {
    fn write_xlsx(&self, spec: &XlsxSpec, out: &Path) -> Result<Artifact>;
    fn write_docx(&self, spec: &DocxSpec, out: &Path) -> Result<Artifact>;
    fn write_pptx(&self, spec: &PptxSpec, out: &Path) -> Result<Artifact>;
}

#[async_trait]
pub trait Sandbox: Send + Sync {
    async fn run(
        &self,
        cmd: &str,
        args: &[String],
        workdir: &Path,
        limits: &SandboxLimits,
    ) -> Result<SandboxOutput>;
}

pub trait NetMonitor: Send + Sync {
    fn snapshot(&self, root_pid: u32) -> NetStatus;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netstatus_lan_scoped_serde_round_trip() {
        let obs = vec![SocketObservation {
            pid: 42,
            protocol: "tcp4".into(),
            local_addr: "192.168.1.10:51111".into(),
            remote_addr: "192.168.1.50:587".into(),
        }];
        let status = NetStatus::LanScoped(obs);
        let json = serde_json::to_string(&status).expect("serialize LanScoped");
        assert!(json.contains("\"lan_scoped\""), "json={json}");
        let back: NetStatus = serde_json::from_str(&json).expect("deserialize LanScoped");
        assert_eq!(back, status);

        let clean = serde_json::to_string(&NetStatus::Clean).expect("serialize Clean");
        assert_eq!(
            serde_json::from_str::<NetStatus>(&clean).expect("deserialize Clean"),
            NetStatus::Clean
        );
        let violation = NetStatus::Violation(vec![SocketObservation {
            pid: 7,
            protocol: "tcp4".into(),
            local_addr: "192.168.1.10:51112".into(),
            remote_addr: "8.8.8.8:443".into(),
        }]);
        let vjson = serde_json::to_string(&violation).expect("serialize Violation");
        assert!(vjson.contains("\"violation\""), "json={vjson}");
        assert_eq!(
            serde_json::from_str::<NetStatus>(&vjson).expect("deserialize Violation"),
            violation
        );
    }
}
