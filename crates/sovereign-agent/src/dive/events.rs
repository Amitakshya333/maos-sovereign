//! Exact SSE event payloads matching `docs/dive/CONTRACTS.md` §3.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveStateEvent {
    pub run_id: Option<String>,
    pub state: String,
    pub mode: String,
    pub target_app: Option<String>,
    pub turn: u32,
    pub max_turns: u32,
    pub lease_expires_at: Option<String>,
    pub reason: Option<String>,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiveCaptionEvent {
    pub session_id: String,
    pub text: String,
    pub is_final: bool,
    pub engine: String,
    pub confidence: Option<f32>,
    pub ts: String,
}

/// NEVER includes raw typed text or pixels (`CONTRACTS.md` §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveActionEvent {
    pub run_id: String,
    pub turn: u32,
    pub seq: u64,
    pub verb: String,
    pub human_summary: String,
    pub raw_line: String,
    pub target_role: Option<String>,
    pub target_name: Option<String>,
    pub gate_verdict: String,
    pub outcome: String,
    pub settle: String,
    pub typed_len: Option<usize>,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveConfirmEvent {
    pub run_id: String,
    pub approval_id: String,
    pub scope: String,
    pub verb: Option<String>,
    pub summary: String,
    pub target_app: String,
    pub target_name: Option<String>,
    pub reason: String,
    pub risk_tier: String,
    pub countdown_s: u64,
    /// Always `false` for confirm-class actions (`CONTRACTS.md` §3).
    pub allow_always: bool,
    pub expires_at: String,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveDoneEvent {
    pub run_id: String,
    pub status: String,
    pub model_claim: String,
    #[serde(default)]
    pub model_summary: Option<String>,
    pub verified: Option<bool>,
    pub verify_reason: Option<String>,
    pub turns: u32,
    pub elapsed_ms: u64,
    pub model_swaps: u32,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum DiveSseEvent {
    DiveState(DiveStateEvent),
    DiveCaption(DiveCaptionEvent),
    DiveAction(DiveActionEvent),
    DiveConfirm(DiveConfirmEvent),
    DiveDone(DiveDoneEvent),
}

impl DiveSseEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            DiveSseEvent::DiveState(_) => "dive_state",
            DiveSseEvent::DiveCaption(_) => "dive_caption",
            DiveSseEvent::DiveAction(_) => "dive_action",
            DiveSseEvent::DiveConfirm(_) => "dive_confirm",
            DiveSseEvent::DiveDone(_) => "dive_done",
        }
    }

    pub fn data_json(&self) -> serde_json::Value {
        match self {
            DiveSseEvent::DiveState(v) => serde_json::to_value(v).unwrap_or_default(),
            DiveSseEvent::DiveCaption(v) => serde_json::to_value(v).unwrap_or_default(),
            DiveSseEvent::DiveAction(v) => serde_json::to_value(v).unwrap_or_default(),
            DiveSseEvent::DiveConfirm(v) => serde_json::to_value(v).unwrap_or_default(),
            DiveSseEvent::DiveDone(v) => serde_json::to_value(v).unwrap_or_default(),
        }
    }
}
