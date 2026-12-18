use crate::bots::BotPublic;
use crate::ring_cli::format_step_result;
use crate::tui::client::{
    ChatStreamUpdate, DaemonSnapshot, DaemonStatusInfo, HealthInfo, IngestReportResponse,
    KbStatusInfo, ModelsInfo, NetmonInfo, RingApprovalPayload, RingConfigInfo, RingStreamEvent,
    RingStreamUpdate, RingUndoSummary,
};
use console::Key;
use sovereign_agent::ring::{AutoApprove, Plan, RunMode, StepStatus, Tier};
use sovereign_safety::AuditVerifyReport;
use sovereign_types::{ApprovalRequest, Artifact, AuditEvent, KbHit, ModelRole, NetStatus};
use std::collections::{HashMap, HashSet};

pub const DEFAULT_SEARCH_LIMIT: usize = 12;
const MAX_TRANSCRIPT_ENTRIES: usize = 400;
const MAX_COMMAND_HISTORY: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiTab {
    Chat = 0,
    Knowledge = 1,
    Approvals = 2,
    Artifacts = 3,
    Models = 4,
    Monitor = 5,
    Audit = 6,
    Ring = 7,
}

impl TuiTab {
    pub const ALL: [TuiTab; 8] = [
        TuiTab::Chat,
        TuiTab::Knowledge,
        TuiTab::Approvals,
        TuiTab::Artifacts,
        TuiTab::Models,
        TuiTab::Monitor,
        TuiTab::Audit,
        TuiTab::Ring,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn number(self) -> usize {
        self.index() + 1
    }

    pub fn from_number(n: usize) -> Option<Self> {
        Self::ALL.get(n.checked_sub(1)?).copied()
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "chat" | "ops" | "home" => Some(TuiTab::Chat),
            "2" | "kb" | "knowledge" | "search" => Some(TuiTab::Knowledge),
            "3" | "approvals" | "approval" => Some(TuiTab::Approvals),
            "4" | "artifacts" | "artifact" | "files" => Some(TuiTab::Artifacts),
            "5" | "models" | "model" | "gpu" | "vram" => Some(TuiTab::Models),
            "6" | "monitor" | "netmon" | "net" | "airgap" => Some(TuiTab::Monitor),
            "7" | "audit" | "trail" | "log" => Some(TuiTab::Audit),
            "8" | "ring" => Some(TuiTab::Ring),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TuiTab::Chat => "Chat & Ops",
            TuiTab::Knowledge => "Knowledge",
            TuiTab::Approvals => "Approvals",
            TuiTab::Artifacts => "Artifacts",
            TuiTab::Models => "Models & GPU",
            TuiTab::Monitor => "Net Monitor",
            TuiTab::Audit => "Audit Trail",
            TuiTab::Ring => "Ring",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputOverlay {
    None,
    KbSearch,
    KbIngest,
    SetToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemLevel {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalCardState {
    Pending,
    Submitting,
    Allowed,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InlineApproval {
    pub request: ApprovalRequest,
    pub state: ApprovalCardState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatToolItem {
    pub name: String,
    pub args_preview: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEntry {
    User {
        bot_id: String,
        text: String,
    },
    Assistant {
        bot_id: String,
        text: String,
        streaming: bool,
        tool_calls: Vec<ChatToolItem>,
        approvals: Vec<InlineApproval>,
        artifacts: Vec<Artifact>,
        done_meta: Option<String>,
        error: Option<String>,
    },
    System {
        level: SystemLevel,
        text: String,
    },
    Block {
        title: String,
        level: SystemLevel,
        lines: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalHistoryEntry {
    pub approval_id: String,
    pub run_id: String,
    pub tool: String,
    pub risk: String,
    pub decision: String,
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiAction {
    Quit,
    RefreshSnapshot,
    StartChat {
        bot_id: String,
        prompt: String,
        attachments: Vec<String>,
    },
    CancelChat,
    DecideApproval {
        id: String,
        allow: bool,
    },
    SearchKb {
        query: String,
        limit: usize,
    },
    IngestKb {
        path: String,
    },
    DownloadArtifact {
        id: String,
    },
    VerifyAudit,
    ExportAudit,
    SetToken {
        token: String,
    },
    StartRingRun {
        prompt: String,
        mode: RunMode,
        auto_approve: AutoApprove,
    },
    CancelRingRun {
        run_id: String,
    },
    RingUndo {
        journal_id: String,
    },
    RingResume {
        run_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingFeedLine {
    pub level: SystemLevel,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct RingTabState {
    pub enabled: bool,
    pub config_loaded: bool,
    pub config: Option<RingConfigInfo>,
    pub dry_run: bool,
    pub running: bool,
    pub run_id: Option<String>,
    pub run_user: String,
    pub route_line: Option<String>,
    pub plan: Option<Plan>,
    pub feed: Vec<RingFeedLine>,
    pub prose_buf: String,
    pub prose_header_shown: bool,
    pub pending_approval: Option<RingApprovalPayload>,
    pub done_summary: Option<String>,
    pub done_status: Option<String>,
    pub done_remaining: Vec<String>,
    pub undo_journals: Vec<RingUndoSummary>,
    pub scroll_from_bottom: usize,
    pub last_viewport_rows: usize,
    pub last_total_rows: usize,
}

pub fn is_ring_strict_approval(req: &ApprovalRequest) -> bool {
    if req.args.get("tier").and_then(|v| v.as_str()) == Some("strict") {
        return true;
    }
    req.tool == "email_send"
        && req
            .args
            .get("ring")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
}

/// Strip ANSI escape sequences and non-printable control characters from untrusted strings
/// before rendering in the TUI so model/OCR/KB/audit text cannot corrupt terminal state.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let stripped = console::strip_ansi_codes(raw);
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        match ch {
            '\n' | '\r' | '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Sanitize multiline text while preserving intentional line breaks (`\n`) for wrapped display.
pub fn sanitize_multiline_text(raw: &str) -> String {
    let stripped = console::strip_ansi_codes(raw);
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        match ch {
            '\n' => out.push('\n'),
            '\r' => {}
            '\t' => out.push_str("  "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub struct TuiState {
    pub base_url: String,
    pub embedded_daemon: bool,
    pub active_tab: TuiTab,
    pub status_message: String,
    pub status_level: SystemLevel,
    pub auth_required: bool,
    pub auto_approve: bool,

    // Daemon snapshot state
    pub api_online: Option<bool>,
    pub health: Option<HealthInfo>,
    pub health_error: Option<String>,
    pub status: Option<DaemonStatusInfo>,
    pub status_error: Option<String>,
    pub bots: Vec<BotPublic>,
    pub bots_error: Option<String>,
    pub models: Option<ModelsInfo>,
    pub models_error: Option<String>,
    pub kb_status: Option<KbStatusInfo>,
    pub kb_status_error: Option<String>,
    pub pending_approvals: Vec<ApprovalRequest>,
    pub approvals_error: Option<String>,
    pub submitting_approvals: HashSet<String>,
    pub artifacts: Vec<Artifact>,
    pub artifacts_error: Option<String>,
    pub netmon: Option<NetmonInfo>,
    pub netmon_error: Option<String>,
    pub audit_events: Vec<AuditEvent>,
    pub audit_error: Option<String>,
    pub audit_verify: Option<AuditVerifyReport>,
    pub audit_verify_error: Option<String>,

    // Chat & command input
    pub selected_bot_id: String,
    pub attachments: Vec<String>,
    pub prompt_input: String,
    pub overlay: InputOverlay,
    pub overlay_input: String,
    pub command_history: Vec<String>,
    pub history_cursor: Option<usize>,
    pub transcript: Vec<TranscriptEntry>,
    pub chat_streaming: bool,
    pub chat_scroll_from_bottom: usize,
    pub chat_last_viewport_rows: usize,
    pub chat_last_total_rows: usize,

    // Per-tab search & selection state
    pub kb_query: String,
    pub kb_hits: Vec<KbHit>,
    pub kb_search_error: Option<String>,
    pub kb_searching: bool,
    pub kb_ingesting: bool,
    pub kb_last_ingest: Option<String>,
    pub kb_selected: usize,

    pub approval_selected: usize,
    pub artifact_selected: usize,
    pub artifact_last_saved: Option<String>,
    pub audit_scroll: usize,
    pub ring: RingTabState,
}

impl TuiState {
    pub fn new(
        base_url: impl Into<String>,
        embedded_daemon: bool,
        initial_bot: impl Into<String>,
        auto_approve: bool,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            embedded_daemon,
            active_tab: TuiTab::Chat,
            status_message: "Connecting to daemon... Type a prompt or /help for commands."
                .to_owned(),
            status_level: SystemLevel::Info,
            auth_required: false,
            auto_approve,
            api_online: None,
            health: None,
            health_error: None,
            status: None,
            status_error: None,
            bots: Vec::new(),
            bots_error: None,
            models: None,
            models_error: None,
            kb_status: None,
            kb_status_error: None,
            pending_approvals: Vec::new(),
            approvals_error: None,
            submitting_approvals: HashSet::new(),
            artifacts: Vec::new(),
            artifacts_error: None,
            netmon: None,
            netmon_error: None,
            audit_events: Vec::new(),
            audit_error: None,
            audit_verify: None,
            audit_verify_error: None,
            selected_bot_id: initial_bot.into(),
            attachments: Vec::new(),
            prompt_input: String::new(),
            overlay: InputOverlay::None,
            overlay_input: String::new(),
            command_history: Vec::new(),
            history_cursor: None,
            transcript: Vec::new(),
            chat_streaming: false,
            chat_scroll_from_bottom: 0,
            chat_last_viewport_rows: 12,
            chat_last_total_rows: 0,
            kb_query: String::new(),
            kb_hits: Vec::new(),
            kb_search_error: None,
            kb_searching: false,
            kb_ingesting: false,
            kb_last_ingest: None,
            kb_selected: 0,
            approval_selected: 0,
            artifact_selected: 0,
            artifact_last_saved: None,
            audit_scroll: 0,
            ring: RingTabState::default(),
        }
    }

    /// Tabs currently visible (`[8] Ring` hidden when `/api/ring/config` returns 404).
    pub fn visible_tabs(&self) -> Vec<TuiTab> {
        if self.ring.enabled {
            TuiTab::ALL.to_vec()
        } else {
            TuiTab::ALL[..7].to_vec()
        }
    }

    fn cycle_tab(&mut self, forward: bool) {
        let tabs = self.visible_tabs();
        let cur = tabs.iter().position(|&t| t == self.active_tab).unwrap_or(0);
        let next = if forward {
            (cur + 1) % tabs.len()
        } else {
            (cur + tabs.len() - 1) % tabs.len()
        };
        self.active_tab = tabs[next];
        self.set_status(
            SystemLevel::Info,
            format!(
                "Switched to [{}] {}.",
                self.active_tab.number(),
                self.active_tab.label()
            ),
        );
    }

    pub fn active_bot(&self) -> Option<&BotPublic> {
        self.bots.iter().find(|b| b.id == self.selected_bot_id)
    }

    pub fn cycle_bot(&mut self) {
        if self.bots.is_empty() {
            const FALLBACK: [&str; 5] = ["lead", "analyst", "engineer", "doc-writer", "inspector"];
            let idx = FALLBACK
                .iter()
                .position(|&id| id == self.selected_bot_id)
                .map(|i| (i + 1) % FALLBACK.len())
                .unwrap_or(0);
            self.selected_bot_id = FALLBACK[idx].to_owned();
        } else {
            let idx = self
                .bots
                .iter()
                .position(|b| b.id == self.selected_bot_id)
                .map(|i| (i + 1) % self.bots.len())
                .unwrap_or(0);
            self.selected_bot_id = self.bots[idx].id.clone();
        }
        self.set_status(
            SystemLevel::Info,
            format!("Active persona switched to '{}'.", self.selected_bot_id),
        );
    }

    pub fn set_status(&mut self, level: SystemLevel, msg: impl Into<String>) {
        self.status_level = level;
        self.status_message = sanitize_terminal_text(&msg.into());
    }

    pub fn push_transcript(&mut self, entry: TranscriptEntry) {
        self.transcript.push(entry);
        if self.transcript.len() > MAX_TRANSCRIPT_ENTRIES {
            let drain = self.transcript.len() - MAX_TRANSCRIPT_ENTRIES;
            self.transcript.drain(..drain);
        }
    }

    pub fn apply_snapshot(&mut self, snap: DaemonSnapshot) {
        match snap.health {
            Ok(h) => {
                self.api_online = Some(true);
                self.health = Some(h);
                self.health_error = None;
            }
            Err(e) => {
                self.api_online = Some(false);
                self.health_error = Some(e);
            }
        }

        let mut saw_401 = false;
        let check_auth = |err: &str| err.contains("401 Unauthorized");

        match snap.status {
            Ok(s) => {
                self.status = Some(s);
                self.status_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.status_error = Some(e);
            }
        }
        match snap.bots {
            Ok(b) => {
                if !b.is_empty() && !b.iter().any(|item| item.id == self.selected_bot_id) {
                    self.selected_bot_id = b[0].id.clone();
                }
                self.bots = b;
                self.bots_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.bots_error = Some(e);
            }
        }
        match snap.models {
            Ok(m) => {
                self.models = Some(m);
                self.models_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.models_error = Some(e);
            }
        }
        match snap.kb_status {
            Ok(k) => {
                self.kb_status = Some(k);
                self.kb_status_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.kb_status_error = Some(e);
            }
        }
        match snap.approvals {
            Ok(items) => {
                let live_ids: HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
                self.submitting_approvals.retain(|id| live_ids.contains(id));
                self.pending_approvals = items;
                self.approvals_error = None;
                if self.approval_selected >= self.pending_approvals.len()
                    && !self.pending_approvals.is_empty()
                {
                    self.approval_selected = self.pending_approvals.len() - 1;
                }
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.approvals_error = Some(e);
            }
        }
        match snap.artifacts {
            Ok(arts) => {
                self.artifacts = arts;
                self.artifacts_error = None;
                if self.artifact_selected >= self.artifacts.len() && !self.artifacts.is_empty() {
                    self.artifact_selected = self.artifacts.len() - 1;
                }
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.artifacts_error = Some(e);
            }
        }
        match snap.netmon {
            Ok(n) => {
                self.netmon = Some(n);
                self.netmon_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.netmon_error = Some(e);
            }
        }
        match snap.audit_events {
            Ok(events) => {
                for ev in events {
                    if self
                        .audit_events
                        .last()
                        .is_none_or(|last| ev.seq > last.seq)
                    {
                        self.audit_events.push(ev);
                    }
                }
                self.audit_error = None;
            }
            Err(e) => {
                saw_401 |= check_auth(&e);
                self.audit_error = Some(e);
            }
        }

        self.auth_required = saw_401;
        match snap.ring_config {
            Ok(Some(cfg)) => {
                self.ring.config_loaded = true;
                self.ring.enabled = cfg.enabled;
                if !cfg.user.is_empty() && self.ring.run_user.is_empty() {
                    self.ring.run_user = cfg.user.clone();
                }
                self.ring.config = Some(cfg);
                if !self.ring.enabled && self.active_tab == TuiTab::Ring {
                    self.active_tab = TuiTab::Chat;
                }
            }
            Ok(None) => {
                self.ring.config_loaded = true;
                self.ring.enabled = false;
                self.ring.config = None;
                if self.active_tab == TuiTab::Ring {
                    self.active_tab = TuiTab::Chat;
                }
            }
            Err(_) => {}
        }
        if let Ok(journals) = snap.ring_undo {
            if self.ring.enabled {
                self.ring.undo_journals = journals;
            }
        }
        if self.status_message.starts_with("Connecting to daemon") && self.api_online == Some(true)
        {
            if self.auth_required {
                self.set_status(
                    SystemLevel::Warn,
                    "Daemon reachable but unauthorized. Run /token <token> or press T.",
                );
            } else {
                self.set_status(
                    SystemLevel::Ok,
                    "Connected. Type a prompt or /help for commands.",
                );
            }
        }
    }

    pub fn last_audit_seq(&self) -> Option<u64> {
        self.audit_events.last().map(|e| e.seq)
    }

    pub fn approval_history(&self) -> Vec<ApprovalHistoryEntry> {
        let mut by_id: HashMap<String, ApprovalHistoryEntry> = HashMap::new();
        let mut cancelled_runs: HashSet<String> = HashSet::new();
        let pending_ids: HashSet<&str> = self
            .pending_approvals
            .iter()
            .map(|p| p.id.as_str())
            .collect();

        for ev in &self.audit_events {
            if ev.event.get("kind").and_then(|v| v.as_str()) == Some("agent_run_cancelled") {
                if let Some(run_id) = ev.event.get("run_id").and_then(|v| v.as_str()) {
                    cancelled_runs.insert(run_id.to_owned());
                }
            }
        }

        for ev in &self.audit_events {
            let kind = ev.event.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let Some(id) = ev.event.get("approval_id").and_then(|v| v.as_str()) else {
                continue;
            };
            let run_id = ev
                .event
                .get("run_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            if kind == "agent_approval_requested" {
                let decision = if pending_ids.contains(id) {
                    "pending"
                } else if cancelled_runs.contains(&run_id) {
                    "cancelled"
                } else {
                    "expired"
                };
                by_id.insert(
                    id.to_owned(),
                    ApprovalHistoryEntry {
                        approval_id: id.to_owned(),
                        run_id,
                        tool: ev
                            .event
                            .get("tool")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown")
                            .to_owned(),
                        risk: ev
                            .event
                            .get("risk")
                            .and_then(|v| v.as_str())
                            .unwrap_or("medium")
                            .to_owned(),
                        decision: decision.to_owned(),
                        ts: ev.ts.clone(),
                    },
                );
            } else if kind == "agent_approval_resolved" {
                let outcome = ev
                    .event
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("resolved")
                    .to_owned();
                let entry = by_id
                    .entry(id.to_owned())
                    .or_insert_with(|| ApprovalHistoryEntry {
                        approval_id: id.to_owned(),
                        run_id: run_id.clone(),
                        tool: ev
                            .event
                            .get("tool")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown")
                            .to_owned(),
                        risk: "resolved".to_owned(),
                        decision: outcome.clone(),
                        ts: ev.ts.clone(),
                    });
                entry.decision = outcome;
                entry.ts = ev.ts.clone();
            }
        }

        let mut rows: Vec<ApprovalHistoryEntry> = by_id.into_values().collect();
        rows.sort_by(|a, b| {
            b.ts.cmp(&a.ts)
                .then_with(|| b.approval_id.cmp(&a.approval_id))
        });
        rows
    }

    pub fn apply_chat_update(&mut self, update: ChatStreamUpdate) -> Vec<TuiAction> {
        let mut actions = Vec::new();
        match update {
            ChatStreamUpdate::Token { delta } => {
                if let Some(TranscriptEntry::Assistant { text, .. }) = self.transcript.last_mut() {
                    text.push_str(&sanitize_multiline_text(&delta));
                }
            }
            ChatStreamUpdate::ToolCall(tc) => {
                let preview = sanitize_terminal_text(&tc.arguments.to_string());
                if let Some(TranscriptEntry::Assistant { tool_calls, .. }) =
                    self.transcript.last_mut()
                {
                    tool_calls.push(ChatToolItem {
                        name: sanitize_terminal_text(&tc.name),
                        args_preview: preview,
                    });
                }
                self.set_status(SystemLevel::Info, format!("Running tool {}...", tc.name));
            }
            ChatStreamUpdate::ApprovalRequired(req) => {
                if self.auto_approve {
                    self.set_status(
                        SystemLevel::Warn,
                        format!("Auto-approving {} ({}) [--yes]", req.tool, req.id),
                    );
                    actions.push(TuiAction::DecideApproval {
                        id: req.id.clone(),
                        allow: true,
                    });
                } else {
                    self.set_status(
                        SystemLevel::Warn,
                        format!(
                            "APPROVAL REQUIRED for '{}' ({}) — press Ctrl+Y to allow or Ctrl+N to deny.",
                            req.tool, req.id
                        ),
                    );
                }
                if !self.pending_approvals.iter().any(|p| p.id == req.id) {
                    self.pending_approvals.push(req.clone());
                }
                if let Some(TranscriptEntry::Assistant { approvals, .. }) =
                    self.transcript.last_mut()
                {
                    approvals.push(InlineApproval {
                        request: req,
                        state: if self.auto_approve {
                            ApprovalCardState::Submitting
                        } else {
                            ApprovalCardState::Pending
                        },
                    });
                }
            }
            ChatStreamUpdate::Artifact(art) => {
                if !self.artifacts.iter().any(|a| a.id == art.id) {
                    self.artifacts.push(art.clone());
                }
                if let Some(TranscriptEntry::Assistant { artifacts, .. }) =
                    self.transcript.last_mut()
                {
                    artifacts.push(art);
                }
            }
            ChatStreamUpdate::Done {
                summary,
                model_used,
                audit_seq,
            } => {
                self.chat_streaming = false;
                if let Some(TranscriptEntry::Assistant {
                    text,
                    streaming,
                    done_meta,
                    ..
                }) = self.transcript.last_mut()
                {
                    *streaming = false;
                    if text.trim().is_empty() && !summary.trim().is_empty() {
                        *text = sanitize_multiline_text(&summary);
                    }
                    *done_meta = Some(format!(
                        "model={} · audit_seq={}",
                        sanitize_terminal_text(&model_used),
                        audit_seq
                    ));
                }
                self.set_status(
                    SystemLevel::Ok,
                    format!("Run completed ({model_used}, audit #{audit_seq})."),
                );
                actions.push(TuiAction::RefreshSnapshot);
            }
            ChatStreamUpdate::Error { code, message } => {
                self.chat_streaming = false;
                self.mark_inline_pending_cancelled();
                if let Some(TranscriptEntry::Assistant {
                    streaming, error, ..
                }) = self.transcript.last_mut()
                {
                    *streaming = false;
                    *error = Some(format!("[{code}] {}", sanitize_terminal_text(&message)));
                } else {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Error,
                        text: format!("[{code}] {message}"),
                    });
                }
                self.set_status(
                    SystemLevel::Error,
                    format!("Chat error [{code}]: {message}"),
                );
                actions.push(TuiAction::RefreshSnapshot);
            }
            ChatStreamUpdate::StreamEndedUnexpectedly => {
                self.chat_streaming = false;
                self.mark_inline_pending_cancelled();
                if let Some(TranscriptEntry::Assistant {
                    streaming, error, ..
                }) = self.transcript.last_mut()
                {
                    *streaming = false;
                    if error.is_none() {
                        *error =
                            Some("SSE stream ended unexpectedly before terminal event.".to_owned());
                    }
                }
                self.set_status(
                    SystemLevel::Error,
                    "Chat stream ended unexpectedly before completion.",
                );
                actions.push(TuiAction::RefreshSnapshot);
            }
        }
        actions
    }

    pub fn mark_approval_decision(&mut self, id: &str, allow: bool, ok: bool, detail: &str) {
        self.submitting_approvals.remove(id);
        if ok {
            self.pending_approvals.retain(|p| p.id != id);
            if self.approval_selected >= self.pending_approvals.len()
                && !self.pending_approvals.is_empty()
            {
                self.approval_selected = self.pending_approvals.len() - 1;
            }
            if self
                .ring
                .pending_approval
                .as_ref()
                .is_some_and(|p| p.id == id)
            {
                self.ring.pending_approval = None;
            }
        }
        for entry in &mut self.transcript {
            if let TranscriptEntry::Assistant { approvals, .. } = entry {
                for card in approvals {
                    if card.request.id == id {
                        card.state = if ok {
                            if allow {
                                ApprovalCardState::Allowed
                            } else {
                                ApprovalCardState::Denied
                            }
                        } else {
                            ApprovalCardState::Pending
                        };
                    }
                }
            }
        }
        if ok {
            self.set_status(
                if allow {
                    SystemLevel::Ok
                } else {
                    SystemLevel::Warn
                },
                format!("Approval {id}: {detail}."),
            );
        } else {
            self.set_status(
                SystemLevel::Error,
                format!("Approval {id} failed: {detail}"),
            );
        }
    }

    fn mark_inline_pending_cancelled(&mut self) {
        for entry in &mut self.transcript {
            if let TranscriptEntry::Assistant { approvals, .. } = entry {
                for card in approvals {
                    if matches!(
                        card.state,
                        ApprovalCardState::Pending | ApprovalCardState::Submitting
                    ) {
                        card.state = ApprovalCardState::Cancelled;
                    }
                }
            }
        }
    }

    pub fn apply_kb_search_result(&mut self, query: &str, result: Result<Vec<KbHit>, String>) {
        self.kb_searching = false;
        self.kb_query = query.to_owned();
        self.kb_selected = 0;
        match result {
            Ok(hits) => {
                let count = hits.len();
                self.kb_hits = hits.clone();
                self.kb_search_error = None;
                let mut block_lines = Vec::new();
                if hits.is_empty() {
                    block_lines.push(format!("No KB matches for '{query}'."));
                } else {
                    for (idx, h) in hits.iter().take(6).enumerate() {
                        let page = h
                            .page
                            .map(|p| format!("p.{p}"))
                            .unwrap_or_else(|| "p.-".to_owned());
                        let flag = if h.requires_review {
                            " [NEEDS REVIEW]"
                        } else {
                            ""
                        };
                        let snippet: String =
                            sanitize_terminal_text(&h.text).chars().take(120).collect();
                        block_lines.push(format!(
                            "[{}] {} ({}) score={:.3}{} — {}",
                            idx + 1,
                            sanitize_terminal_text(&h.source_path),
                            page,
                            h.score,
                            flag,
                            snippet
                        ));
                    }
                }
                self.push_transcript(TranscriptEntry::Block {
                    title: format!("KB SEARCH: {query} ({count} hits)"),
                    level: SystemLevel::Info,
                    lines: block_lines,
                });
                self.set_status(
                    SystemLevel::Ok,
                    format!("KB search: {count} hit(s) for '{query}'."),
                );
            }
            Err(err) => {
                self.kb_search_error = Some(err.clone());
                self.push_transcript(TranscriptEntry::System {
                    level: SystemLevel::Error,
                    text: format!("KB search failed: {err}"),
                });
                self.set_status(SystemLevel::Error, format!("KB search failed: {err}"));
            }
        }
    }

    pub fn apply_kb_ingest_result(
        &mut self,
        path: &str,
        result: Result<IngestReportResponse, String>,
    ) {
        self.kb_ingesting = false;
        match result {
            Ok(report) => {
                let summary = format!(
                    "Ingested {} doc(s) from '{}' (requires_review={}, failed={}, warnings={})",
                    report.ingested_docs,
                    path,
                    report.requires_review_count,
                    report.failed_files.len(),
                    report.warnings.len()
                );
                self.kb_last_ingest = Some(summary.clone());
                let mut lines = vec![summary.clone()];
                for failed in report.failed_files.iter().take(8) {
                    lines.push(format!(
                        "FAILED {}: {}",
                        sanitize_terminal_text(&failed.path.to_string_lossy()),
                        sanitize_terminal_text(&failed.reason)
                    ));
                }
                for warn in report.warnings.iter().take(8) {
                    lines.push(format!(
                        "WARN [{}] {}: {}",
                        sanitize_terminal_text(&warn.code),
                        sanitize_terminal_text(&warn.path.to_string_lossy()),
                        sanitize_terminal_text(&warn.message)
                    ));
                }
                let level = if report.failed_files.is_empty() && report.warnings.is_empty() {
                    SystemLevel::Ok
                } else {
                    SystemLevel::Warn
                };
                self.push_transcript(TranscriptEntry::Block {
                    title: "KB INGEST REPORT".to_owned(),
                    level,
                    lines,
                });
                self.set_status(level, summary);
            }
            Err(err) => {
                self.kb_last_ingest = Some(format!("Ingest failed: {err}"));
                self.push_transcript(TranscriptEntry::System {
                    level: SystemLevel::Error,
                    text: format!("KB ingest failed: {err}"),
                });
                self.set_status(SystemLevel::Error, format!("KB ingest failed: {err}"));
            }
        }
    }

    pub fn apply_audit_verify_result(&mut self, result: Result<AuditVerifyReport, String>) {
        match result {
            Ok(report) => {
                self.audit_verify_error = None;
                let msg = if report.ok {
                    format!(
                        "Audit chain VERIFIED across {} event(s).",
                        report.checked_events
                    )
                } else {
                    format!(
                        "Audit verification {:?} after {} event(s): {}",
                        report.status,
                        report.checked_events,
                        report.error.as_deref().unwrap_or("mismatch")
                    )
                };
                let level = if report.ok {
                    SystemLevel::Ok
                } else {
                    SystemLevel::Error
                };
                self.audit_verify = Some(report);
                self.push_transcript(TranscriptEntry::System {
                    level,
                    text: msg.clone(),
                });
                self.set_status(level, msg);
            }
            Err(err) => {
                self.audit_verify_error = Some(err.clone());
                self.push_transcript(TranscriptEntry::System {
                    level: SystemLevel::Error,
                    text: format!("Audit verify failed: {err}"),
                });
                self.set_status(SystemLevel::Error, format!("Audit verify failed: {err}"));
            }
        }
    }

    pub fn handle_key(&mut self, key: Key) -> Vec<TuiAction> {
        if matches!(key, Key::CtrlC | Key::Char('\x03')) {
            return vec![TuiAction::Quit];
        }

        if self.overlay != InputOverlay::None {
            return self.handle_overlay_key(key);
        }

        match key {
            Key::Tab => {
                self.cycle_tab(true);
                Vec::new()
            }
            Key::BackTab => {
                self.cycle_tab(false);
                Vec::new()
            }
            _ => match self.active_tab {
                TuiTab::Chat | TuiTab::Ring => self.handle_prompt_tab_key(key),
                _ => self.handle_panel_key(key),
            },
        }
    }

    fn handle_overlay_key(&mut self, key: Key) -> Vec<TuiAction> {
        match key {
            Key::Escape => {
                self.overlay = InputOverlay::None;
                self.overlay_input.clear();
                self.set_status(SystemLevel::Info, "Input cancelled.");
                Vec::new()
            }
            Key::Backspace => {
                self.overlay_input.pop();
                Vec::new()
            }
            Key::Enter => {
                let mode = self.overlay.clone();
                let value = self.overlay_input.trim().to_owned();
                self.overlay = InputOverlay::None;
                self.overlay_input.clear();
                if value.is_empty() {
                    self.set_status(SystemLevel::Info, "Nothing entered.");
                    return Vec::new();
                }
                match mode {
                    InputOverlay::KbSearch => {
                        self.kb_searching = true;
                        self.set_status(
                            SystemLevel::Info,
                            format!("Searching KB for '{value}'..."),
                        );
                        vec![TuiAction::SearchKb {
                            query: value,
                            limit: DEFAULT_SEARCH_LIMIT,
                        }]
                    }
                    InputOverlay::KbIngest => {
                        self.kb_ingesting = true;
                        self.set_status(SystemLevel::Info, format!("Ingesting '{value}'..."));
                        vec![TuiAction::IngestKb { path: value }]
                    }
                    InputOverlay::SetToken => {
                        self.set_status(SystemLevel::Info, "Updating daemon Bearer token...");
                        vec![TuiAction::SetToken { token: value }]
                    }
                    InputOverlay::None => Vec::new(),
                }
            }
            Key::Char(ch) if !ch.is_control() => {
                self.overlay_input.push(ch);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_prompt_tab_key(&mut self, key: Key) -> Vec<TuiAction> {
        let in_ring = self.active_tab == TuiTab::Ring;
        match key {
            Key::Char('\x02') if !in_ring => {
                // Ctrl+B cycles active bot persona cleanly
                self.cycle_bot();
                Vec::new()
            }
            Key::Char('\x19') => {
                // Ctrl+Y approves top pending non-strict approval
                self.decide_top_pending(true)
            }
            Key::Char('\x0e') => {
                // Ctrl+N denies top pending approval
                self.decide_top_pending(false)
            }
            Key::Char('\x12') => {
                // Ctrl+R refreshes snapshot
                self.set_status(SystemLevel::Info, "Refreshing daemon telemetry...");
                vec![TuiAction::RefreshSnapshot]
            }
            Key::Char('\x18') => {
                // Ctrl+X cancels active streaming chat or Ring run
                if in_ring {
                    self.cancel_active_ring()
                } else if self.chat_streaming {
                    self.cancel_active_chat()
                } else {
                    Vec::new()
                }
            }
            Key::Char('\x0c') => {
                if in_ring {
                    self.ring.feed.clear();
                    self.ring.prose_buf.clear();
                    self.ring.scroll_from_bottom = 0;
                    self.set_status(SystemLevel::Info, "Ring feed cleared.");
                } else {
                    self.transcript.clear();
                    self.chat_scroll_from_bottom = 0;
                    self.set_status(SystemLevel::Info, "Transcript cleared.");
                }
                Vec::new()
            }
            Key::Char('u') | Key::Char('U')
                if in_ring && self.prompt_input.is_empty() && !self.ring.running =>
            {
                self.trigger_newest_undo()
            }
            Key::Escape => {
                if !self.prompt_input.is_empty() {
                    self.prompt_input.clear();
                    self.history_cursor = None;
                    self.set_status(SystemLevel::Info, "Input cleared.");
                    Vec::new()
                } else if in_ring && self.ring.running {
                    self.cancel_active_ring()
                } else if !in_ring && self.chat_streaming {
                    self.cancel_active_chat()
                } else if !in_ring && !self.transcript.is_empty() {
                    self.transcript.clear();
                    self.chat_scroll_from_bottom = 0;
                    self.set_status(SystemLevel::Info, "Returned to Mission Control home.");
                    Vec::new()
                } else {
                    Vec::new()
                }
            }
            Key::Backspace => {
                self.prompt_input.pop();
                self.history_cursor = None;
                Vec::new()
            }
            Key::Enter => {
                let raw = std::mem::take(&mut self.prompt_input);
                self.history_cursor = None;
                let trimmed = raw.trim().to_owned();
                if trimmed.is_empty() {
                    return Vec::new();
                }
                if self
                    .command_history
                    .last()
                    .is_none_or(|last| last != &trimmed)
                {
                    self.command_history.push(trimmed.clone());
                    if self.command_history.len() > MAX_COMMAND_HISTORY {
                        self.command_history.remove(0);
                    }
                }
                self.execute_input_line(&trimmed)
            }
            Key::ArrowUp => {
                if !self.command_history.is_empty() {
                    let next_idx = match self.history_cursor {
                        Some(idx) => idx.saturating_sub(1),
                        None => self.command_history.len() - 1,
                    };
                    self.history_cursor = Some(next_idx);
                    self.prompt_input = self.command_history[next_idx].clone();
                }
                Vec::new()
            }
            Key::ArrowDown => {
                if let Some(idx) = self.history_cursor {
                    if idx + 1 < self.command_history.len() {
                        let next_idx = idx + 1;
                        self.history_cursor = Some(next_idx);
                        self.prompt_input = self.command_history[next_idx].clone();
                    } else {
                        self.history_cursor = None;
                        self.prompt_input.clear();
                    }
                }
                Vec::new()
            }
            Key::PageUp => {
                if in_ring {
                    let step = self.ring.last_viewport_rows.saturating_sub(1).max(1);
                    let max_scroll = self
                        .ring
                        .last_total_rows
                        .saturating_sub(self.ring.last_viewport_rows);
                    self.ring.scroll_from_bottom =
                        (self.ring.scroll_from_bottom + step).min(max_scroll);
                } else {
                    let step = self.chat_last_viewport_rows.saturating_sub(1).max(1);
                    let max_scroll = self
                        .chat_last_total_rows
                        .saturating_sub(self.chat_last_viewport_rows);
                    self.chat_scroll_from_bottom =
                        (self.chat_scroll_from_bottom + step).min(max_scroll);
                }
                Vec::new()
            }
            Key::PageDown => {
                if in_ring {
                    let step = self.ring.last_viewport_rows.saturating_sub(1).max(1);
                    self.ring.scroll_from_bottom =
                        self.ring.scroll_from_bottom.saturating_sub(step);
                } else {
                    let step = self.chat_last_viewport_rows.saturating_sub(1).max(1);
                    self.chat_scroll_from_bottom =
                        self.chat_scroll_from_bottom.saturating_sub(step);
                }
                Vec::new()
            }
            Key::Home => {
                if in_ring {
                    self.ring.scroll_from_bottom = self
                        .ring
                        .last_total_rows
                        .saturating_sub(self.ring.last_viewport_rows);
                } else {
                    self.chat_scroll_from_bottom = self
                        .chat_last_total_rows
                        .saturating_sub(self.chat_last_viewport_rows);
                }
                Vec::new()
            }
            Key::End => {
                if in_ring {
                    self.ring.scroll_from_bottom = 0;
                } else {
                    self.chat_scroll_from_bottom = 0;
                }
                Vec::new()
            }
            Key::Char(ch) if !ch.is_control() => {
                self.prompt_input.push(ch);
                self.history_cursor = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_panel_key(&mut self, key: Key) -> Vec<TuiAction> {
        match key {
            Key::Char('q') | Key::Char('Q') => vec![TuiAction::Quit],
            Key::Char('/') => {
                self.active_tab = TuiTab::Chat;
                self.prompt_input = "/".to_owned();
                self.set_status(SystemLevel::Info, "Command prompt focused.");
                Vec::new()
            }
            Key::Char(c) if ('1'..='8').contains(&c) => {
                let n = (c as u8 - b'0') as usize;
                if let Some(tab) = TuiTab::from_number(n) {
                    if self.visible_tabs().contains(&tab) {
                        self.active_tab = tab;
                        self.set_status(
                            SystemLevel::Info,
                            format!("Switched to [{}] {}.", tab.number(), tab.label()),
                        );
                    }
                }
                Vec::new()
            }
            Key::Char('r') | Key::Char('R') => {
                self.set_status(SystemLevel::Info, "Refreshing daemon telemetry...");
                vec![TuiAction::RefreshSnapshot]
            }
            Key::Char('b') | Key::Char('B') => {
                self.cycle_bot();
                Vec::new()
            }
            Key::Char('t') | Key::Char('T') => {
                self.overlay = InputOverlay::SetToken;
                self.overlay_input.clear();
                self.set_status(SystemLevel::Info, "Enter daemon Bearer token:");
                Vec::new()
            }
            Key::Char('\x19') => self.decide_top_pending(true),
            Key::Char('\x0e') => self.decide_top_pending(false),
            Key::ArrowUp => {
                self.scroll_active_panel(-1);
                Vec::new()
            }
            Key::ArrowDown => {
                self.scroll_active_panel(1);
                Vec::new()
            }
            Key::PageUp => {
                self.scroll_active_panel(-8);
                Vec::new()
            }
            Key::PageDown => {
                self.scroll_active_panel(8);
                Vec::new()
            }
            _ => match self.active_tab {
                TuiTab::Knowledge => match key {
                    Key::Char('s') | Key::Char('S') | Key::Enter => {
                        self.overlay = InputOverlay::KbSearch;
                        self.overlay_input = self.kb_query.clone();
                        self.set_status(SystemLevel::Info, "Enter Knowledge Base search query:");
                        Vec::new()
                    }
                    Key::Char('i') | Key::Char('I') => {
                        self.overlay = InputOverlay::KbIngest;
                        self.overlay_input.clear();
                        self.set_status(
                            SystemLevel::Info,
                            "Enter file or folder path inside workspace_root / ingest_roots:",
                        );
                        Vec::new()
                    }
                    _ => Vec::new(),
                },
                TuiTab::Approvals => match key {
                    Key::Char('y') | Key::Char('Y') | Key::Enter => {
                        self.decide_selected_approval(true)
                    }
                    Key::Char('n') | Key::Char('N') => self.decide_selected_approval(false),
                    _ => Vec::new(),
                },
                TuiTab::Artifacts => match key {
                    Key::Char('d') | Key::Char('D') | Key::Enter => {
                        if let Some(id) = self
                            .artifacts
                            .get(self.artifact_selected)
                            .map(|a| a.id.clone())
                        {
                            self.set_status(
                                SystemLevel::Info,
                                format!("Downloading artifact {id}..."),
                            );
                            vec![TuiAction::DownloadArtifact { id }]
                        } else {
                            self.set_status(SystemLevel::Warn, "No artifact selected.");
                            Vec::new()
                        }
                    }
                    _ => Vec::new(),
                },
                TuiTab::Audit => match key {
                    Key::Char('v') | Key::Char('V') => {
                        self.set_status(
                            SystemLevel::Info,
                            "Verifying cryptographic audit chain...",
                        );
                        vec![TuiAction::VerifyAudit]
                    }
                    Key::Char('e') | Key::Char('E') => {
                        self.set_status(SystemLevel::Info, "Exporting audit trail JSON...");
                        vec![TuiAction::ExportAudit]
                    }
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            },
        }
    }

    fn scroll_active_panel(&mut self, delta: isize) {
        let clamp_move = |cursor: &mut usize, len: usize| {
            if len > 0 {
                let max = len - 1;
                *cursor = (*cursor as isize + delta).clamp(0, max as isize) as usize;
            }
        };
        match self.active_tab {
            TuiTab::Knowledge => clamp_move(&mut self.kb_selected, self.kb_hits.len()),
            TuiTab::Approvals => {
                clamp_move(&mut self.approval_selected, self.pending_approvals.len());
            }
            TuiTab::Artifacts => clamp_move(&mut self.artifact_selected, self.artifacts.len()),
            TuiTab::Audit => clamp_move(&mut self.audit_scroll, self.audit_events.len()),
            _ => {}
        }
    }

    fn decide_selected_approval(&mut self, allow: bool) -> Vec<TuiAction> {
        let Some(item) = self.pending_approvals.get(self.approval_selected).cloned() else {
            self.set_status(SystemLevel::Warn, "No pending approval selected.");
            return Vec::new();
        };
        if allow && is_ring_strict_approval(&item) {
            self.set_status(SystemLevel::Warn, "type /send to send this email");
            return Vec::new();
        }
        self.submit_approval_decision_inner(&item.id, allow, false)
    }

    fn decide_top_pending(&mut self, allow: bool) -> Vec<TuiAction> {
        if self.active_tab == TuiTab::Ring {
            if let Some(apr) = self.ring.pending_approval.clone() {
                if allow && apr.tier == Tier::Strict {
                    self.set_status(SystemLevel::Warn, "type /send to send this email");
                    return Vec::new();
                }
                return self.submit_approval_decision_inner(&apr.id, allow, false);
            }
        }
        let Some(item) = self.pending_approvals.first().cloned() else {
            self.set_status(SystemLevel::Warn, "No pending approvals right now.");
            return Vec::new();
        };
        if allow && is_ring_strict_approval(&item) {
            self.set_status(SystemLevel::Warn, "type /send to send this email");
            return Vec::new();
        }
        self.submit_approval_decision_inner(&item.id, allow, false)
    }

    fn submit_approval_decision(&mut self, id: &str, allow: bool) -> Vec<TuiAction> {
        if allow {
            let strict_ring = self
                .ring
                .pending_approval
                .as_ref()
                .is_some_and(|p| p.id == id && p.tier == Tier::Strict)
                || self
                    .pending_approvals
                    .iter()
                    .any(|p| p.id == id && is_ring_strict_approval(p));
            if strict_ring {
                self.set_status(SystemLevel::Warn, "type /send to send this email");
                return Vec::new();
            }
        }
        self.submit_approval_decision_inner(id, allow, false)
    }

    fn submit_approval_decision_inner(
        &mut self,
        id: &str,
        allow: bool,
        allow_strict_ring: bool,
    ) -> Vec<TuiAction> {
        if allow && !allow_strict_ring {
            let strict = self
                .ring
                .pending_approval
                .as_ref()
                .is_some_and(|p| p.id == id && p.tier == Tier::Strict)
                || self
                    .pending_approvals
                    .iter()
                    .any(|p| p.id == id && is_ring_strict_approval(p));
            if strict {
                self.set_status(SystemLevel::Warn, "type /send to send this email");
                return Vec::new();
            }
        }
        if self.submitting_approvals.contains(id) {
            return Vec::new();
        }
        self.submitting_approvals.insert(id.to_owned());
        for entry in &mut self.transcript {
            if let TranscriptEntry::Assistant { approvals, .. } = entry {
                for card in approvals {
                    if card.request.id == id {
                        card.state = ApprovalCardState::Submitting;
                    }
                }
            }
        }
        self.set_status(
            SystemLevel::Info,
            format!(
                "Submitting {} for approval {id}...",
                if allow { "ALLOW" } else { "DENY" }
            ),
        );
        vec![TuiAction::DecideApproval {
            id: id.to_owned(),
            allow,
        }]
    }

    fn cancel_active_chat(&mut self) -> Vec<TuiAction> {
        self.chat_streaming = false;
        self.mark_inline_pending_cancelled();
        if let Some(TranscriptEntry::Assistant {
            streaming, error, ..
        }) = self.transcript.last_mut()
        {
            *streaming = false;
            if error.is_none() {
                *error = Some("Run cancelled by operator.".to_owned());
            }
        }
        self.set_status(SystemLevel::Warn, "Active chat run cancelled.");
        vec![TuiAction::CancelChat]
    }

    pub fn execute_input_line(&mut self, line: &str) -> Vec<TuiAction> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        if !trimmed.starts_with('/') {
            if self.active_tab == TuiTab::Ring {
                return self.start_ring_prompt(trimmed);
            }
            if self.chat_streaming {
                self.set_status(
                    SystemLevel::Warn,
                    "A chat run is already streaming. Press Esc or /cancel first.",
                );
                return Vec::new();
            }
            let prompt = trimmed.to_owned();
            let bot_id = self.selected_bot_id.clone();
            let attachments = self.attachments.clone();
            self.chat_scroll_from_bottom = 0;
            self.chat_streaming = true;
            self.push_transcript(TranscriptEntry::User {
                bot_id: bot_id.clone(),
                text: prompt.clone(),
            });
            self.push_transcript(TranscriptEntry::Assistant {
                bot_id: bot_id.clone(),
                text: String::new(),
                streaming: true,
                tool_calls: Vec::new(),
                approvals: Vec::new(),
                artifacts: Vec::new(),
                done_meta: None,
                error: None,
            });
            self.set_status(
                SystemLevel::Info,
                format!("Streaming response from '{bot_id}'..."),
            );
            return vec![TuiAction::StartChat {
                bot_id,
                prompt,
                attachments,
            }];
        }

        let without_slash = trimmed[1..].trim();
        if without_slash.is_empty() {
            return self.show_help();
        }
        let mut split = without_slash.splitn(2, char::is_whitespace);
        let cmd = split.next().unwrap_or("").to_ascii_lowercase();
        let rest = split.next().unwrap_or("").trim();

        match cmd.as_str() {
            "help" | "?" | "commands" => self.show_help(),
            "quit" | "exit" | "q" => vec![TuiAction::Quit],
            "clear" | "cls" => {
                self.transcript.clear();
                self.chat_scroll_from_bottom = 0;
                self.set_status(SystemLevel::Info, "Transcript cleared.");
                Vec::new()
            }
            "cancel" | "stop" => {
                if self.chat_streaming {
                    self.cancel_active_chat()
                } else {
                    self.set_status(SystemLevel::Info, "No active chat run to cancel.");
                    Vec::new()
                }
            }
            "refresh" | "r" => {
                self.set_status(SystemLevel::Info, "Refreshing daemon telemetry...");
                vec![TuiAction::RefreshSnapshot]
            }
            "tab" | "view" => {
                if let Some(tab) = TuiTab::from_name(rest) {
                    if !self.visible_tabs().contains(&tab) {
                        self.set_status(SystemLevel::Warn, "Ring is disabled on the daemon.");
                        return Vec::new();
                    }
                    self.active_tab = tab;
                    self.set_status(
                        SystemLevel::Info,
                        format!("Switched to [{}] {}.", tab.number(), tab.label()),
                    );
                } else {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Warn,
                        text: "Usage: /tab <1..8 | chat | knowledge | approvals | artifacts | models | monitor | audit | ring>".to_owned(),
                    });
                }
                Vec::new()
            }
            "ring" => {
                if rest.is_empty() {
                    if self.ring.config_loaded && !self.ring.enabled {
                        self.set_status(SystemLevel::Warn, "Ring is disabled on the daemon.");
                        return Vec::new();
                    }
                    self.active_tab = TuiTab::Ring;
                    self.set_status(SystemLevel::Info, "Switched to [8] Ring.");
                    Vec::new()
                } else {
                    self.start_ring_prompt(rest)
                }
            }
            "send" => {
                if self.active_tab != TuiTab::Ring {
                    self.set_status(
                        SystemLevel::Warn,
                        "Switch to [8] Ring to use /send for a pending email.",
                    );
                    return Vec::new();
                }
                let Some(apr) = self.ring.pending_approval.clone() else {
                    self.set_status(SystemLevel::Warn, "No strict email approval waiting.");
                    return Vec::new();
                };
                if apr.tier != Tier::Strict {
                    self.set_status(
                        SystemLevel::Warn,
                        "Current Ring approval is not tier strict (use Ctrl+Y).",
                    );
                    return Vec::new();
                }
                self.submit_approval_decision_inner(&apr.id, true, true)
            }
            "undo" => {
                if rest.is_empty() {
                    self.trigger_newest_undo()
                } else {
                    self.set_status(SystemLevel::Info, format!("Undoing journal {rest}..."));
                    vec![TuiAction::RingUndo {
                        journal_id: rest.to_owned(),
                    }]
                }
            }
            "resume" => {
                if rest.is_empty() {
                    self.set_status(SystemLevel::Warn, "Usage: /resume <run_id>");
                    Vec::new()
                } else {
                    self.active_tab = TuiTab::Ring;
                    self.set_status(SystemLevel::Info, format!("Resuming Ring run {rest}..."));
                    vec![TuiAction::RingResume {
                        run_id: rest.to_owned(),
                    }]
                }
            }
            "dry" => {
                match rest.to_ascii_lowercase().as_str() {
                    "on" => self.ring.dry_run = true,
                    "off" => self.ring.dry_run = false,
                    "" => self.ring.dry_run = !self.ring.dry_run,
                    _ => {
                        self.set_status(SystemLevel::Warn, "Usage: /dry [on|off]");
                        return Vec::new();
                    }
                }
                self.set_status(
                    SystemLevel::Info,
                    format!(
                        "Ring dry-run mode: {}.",
                        if self.ring.dry_run { "ON" } else { "OFF" }
                    ),
                );
                Vec::new()
            }
            "bot" | "persona" => {
                if rest.is_empty() {
                    self.cycle_bot();
                } else {
                    let known = self.bots.iter().any(|b| b.id == rest)
                        || matches!(
                            rest,
                            "lead" | "analyst" | "engineer" | "doc-writer" | "inspector"
                        );
                    if known {
                        self.selected_bot_id = rest.to_owned();
                        self.set_status(
                            SystemLevel::Ok,
                            format!("Active persona set to '{rest}'."),
                        );
                    } else {
                        self.push_transcript(TranscriptEntry::System {
                            level: SystemLevel::Warn,
                            text: format!(
                                "Unknown persona '{rest}'. Available: {}",
                                self.available_bot_ids().join(", ")
                            ),
                        });
                    }
                }
                Vec::new()
            }
            "attach" => {
                let cleaned = rest.trim_matches(['"', '\'']);
                if cleaned.is_empty() {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Warn,
                        text: "Usage: /attach <workspace-relative-path>".to_owned(),
                    });
                } else if !self.attachments.iter().any(|a| a == cleaned) {
                    self.attachments.push(cleaned.to_owned());
                    self.set_status(
                        SystemLevel::Ok,
                        format!(
                            "Attached '{}' ({} attachment(s) queued).",
                            cleaned,
                            self.attachments.len()
                        ),
                    );
                }
                Vec::new()
            }
            "detach" | "clear-attach" => {
                self.attachments.clear();
                self.set_status(SystemLevel::Info, "Cleared queued attachments.");
                Vec::new()
            }
            "allow" | "approve" => {
                if rest.is_empty() {
                    self.decide_top_pending(true)
                } else {
                    self.submit_approval_decision(rest, true)
                }
            }
            "deny" | "reject" => {
                if rest.is_empty() {
                    self.decide_top_pending(false)
                } else {
                    self.submit_approval_decision(rest, false)
                }
            }
            "search" | "kb" => {
                if rest.is_empty() {
                    self.active_tab = TuiTab::Knowledge;
                    self.overlay = InputOverlay::KbSearch;
                    self.overlay_input = self.kb_query.clone();
                    Vec::new()
                } else {
                    self.kb_searching = true;
                    self.set_status(SystemLevel::Info, format!("Searching KB for '{rest}'..."));
                    vec![TuiAction::SearchKb {
                        query: rest.to_owned(),
                        limit: DEFAULT_SEARCH_LIMIT,
                    }]
                }
            }
            "ingest" => {
                let target = rest.trim_matches(['"', '\'']);
                if target.is_empty() {
                    self.active_tab = TuiTab::Knowledge;
                    self.overlay = InputOverlay::KbIngest;
                    self.overlay_input.clear();
                    Vec::new()
                } else {
                    self.kb_ingesting = true;
                    self.set_status(SystemLevel::Info, format!("Ingesting '{target}'..."));
                    vec![TuiAction::IngestKb {
                        path: target.to_owned(),
                    }]
                }
            }
            "save" | "download" => {
                let id = if rest.is_empty() {
                    self.artifacts.last().map(|a| a.id.clone())
                } else {
                    Some(rest.to_owned())
                };
                if let Some(id) = id {
                    self.set_status(SystemLevel::Info, format!("Downloading artifact {id}..."));
                    vec![TuiAction::DownloadArtifact { id }]
                } else {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Warn,
                        text: "No artifacts available yet. Usage: /save <artifact_id>".to_owned(),
                    });
                    Vec::new()
                }
            }
            "verify" => {
                self.set_status(SystemLevel::Info, "Verifying cryptographic audit chain...");
                vec![TuiAction::VerifyAudit]
            }
            "export-audit" => {
                self.set_status(SystemLevel::Info, "Exporting audit trail JSON...");
                vec![TuiAction::ExportAudit]
            }
            "token" => {
                if rest.is_empty() {
                    self.overlay = InputOverlay::SetToken;
                    self.overlay_input.clear();
                    Vec::new()
                } else {
                    self.set_status(SystemLevel::Info, "Updating daemon Bearer token...");
                    vec![TuiAction::SetToken {
                        token: rest.to_owned(),
                    }]
                }
            }
            other => {
                if let Some(tab) = TuiTab::from_name(other) {
                    if self.visible_tabs().contains(&tab) {
                        self.active_tab = tab;
                        self.set_status(
                            SystemLevel::Info,
                            format!("Switched to [{}] {}.", tab.number(), tab.label()),
                        );
                    } else {
                        self.set_status(SystemLevel::Warn, "Ring is disabled on the daemon.");
                    }
                } else {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Warn,
                        text: format!("Unknown command '/{other}'. Try /help."),
                    });
                }
                Vec::new()
            }
        }
    }

    fn show_help(&mut self) -> Vec<TuiAction> {
        self.push_transcript(TranscriptEntry::Block {
            title: "MAOS SOVEREIGN TUI COMMANDS & HOTKEYS".to_owned(),
            level: SystemLevel::Info,
            lines: vec![
                "Chat & Navigation:".to_owned(),
                "  <prompt>            Send chat prompt to active persona (streams SSE)".to_owned(),
                "  /bot [id]           Cycle or select persona (Ctrl+B in Chat, B in panels)"
                    .to_owned(),
                "  /attach <path>      Queue workspace-confined attachment (/detach clears)"
                    .to_owned(),
                "  /tab <1..7|name>    Switch panel (Tab / Shift+Tab everywhere; 1-7 on panels)"
                    .to_owned(),
                "  /cancel             Abort active streaming run (or Esc on empty prompt)"
                    .to_owned(),
                "  /clear              Clear transcript and return to Mission Control home"
                    .to_owned(),
                "Approvals, Knowledge, Audit & Artifacts:".to_owned(),
                "  /allow [id]         Allow pending approval (Ctrl+Y anywhere; Y in Approvals)"
                    .to_owned(),
                "  /deny [id]          Deny pending approval (Ctrl+N anywhere; N in Approvals)"
                    .to_owned(),
                "  /search <query>     Search local Knowledge Base (S in Knowledge tab)".to_owned(),
                "  /ingest <path>      Ingest file/folder (I in Knowledge tab)".to_owned(),
                "  /save [artifact_id] Download artifact to workspace/downloads (D in Artifacts)"
                    .to_owned(),
                "  /verify             Verify HMAC/SHA-256 audit chain (V in Audit tab)".to_owned(),
                "  /export-audit       Export audit_export.json (E in Audit tab)".to_owned(),
                "  /token <tok>        Update Bearer token (T in panels)".to_owned(),
                "  /refresh  /quit     Refresh telemetry (Ctrl+R/R) · Exit cleanly (Ctrl+C/Q)"
                    .to_owned(),
            ],
        });
        self.set_status(
            SystemLevel::Info,
            "Command reference printed in transcript.",
        );
        Vec::new()
    }

    pub fn available_bot_ids(&self) -> Vec<String> {
        if self.bots.is_empty() {
            vec![
                "lead".to_owned(),
                "analyst".to_owned(),
                "engineer".to_owned(),
                "doc-writer".to_owned(),
                "inspector".to_owned(),
            ]
        } else {
            self.bots.iter().map(|b| b.id.clone()).collect()
        }
    }

    fn start_ring_prompt(&mut self, prompt: &str) -> Vec<TuiAction> {
        if self.ring.config_loaded && !self.ring.enabled {
            self.set_status(SystemLevel::Warn, "Ring is disabled on the daemon.");
            return Vec::new();
        }
        if self.ring.running {
            self.set_status(
                SystemLevel::Warn,
                "A Ring run is already active. Press Ctrl+X to cancel it first.",
            );
            return Vec::new();
        }
        self.active_tab = TuiTab::Ring;
        self.ring.running = true;
        self.ring.run_id = None;
        self.ring.route_line = None;
        self.ring.plan = None;
        self.ring.feed.clear();
        self.ring.prose_buf.clear();
        self.ring.prose_header_shown = false;
        self.ring.pending_approval = None;
        self.ring.done_summary = None;
        self.ring.done_status = None;
        self.ring.done_remaining.clear();
        self.ring.scroll_from_bottom = 0;

        let mode = if self.ring.dry_run {
            RunMode::DryRun
        } else {
            RunMode::Run
        };
        // Rule 2: for Ring, TUI `--yes` behaves strictly like `--yes-safe` (never confirms `confirm`/`strict`).
        let auto_approve = if self.auto_approve {
            AutoApprove::Safe
        } else {
            AutoApprove::None
        };
        self.set_status(
            SystemLevel::Info,
            format!(
                "Starting Ring run ({})...",
                if self.ring.dry_run { "dry-run" } else { "run" }
            ),
        );
        vec![TuiAction::StartRingRun {
            prompt: prompt.to_owned(),
            mode,
            auto_approve,
        }]
    }

    fn cancel_active_ring(&mut self) -> Vec<TuiAction> {
        let Some(run_id) = self.ring.run_id.clone() else {
            self.ring.running = false;
            return Vec::new();
        };
        self.set_status(
            SystemLevel::Warn,
            format!("Cancelling Ring run {run_id}..."),
        );
        self.ring.feed.push(RingFeedLine {
            level: SystemLevel::Warn,
            text: "cancelling...".to_owned(),
        });
        vec![TuiAction::CancelRingRun { run_id }]
    }

    fn trigger_newest_undo(&mut self) -> Vec<TuiAction> {
        if let Some(first) = self.ring.undo_journals.first() {
            let jid = first.journal_id.clone();
            self.set_status(SystemLevel::Info, format!("Undoing journal {jid}..."));
            vec![TuiAction::RingUndo { journal_id: jid }]
        } else {
            self.set_status(SystemLevel::Warn, "No undoable Ring journals right now.");
            Vec::new()
        }
    }

    pub fn apply_ring_started(&mut self, run_id: &str) {
        self.ring.run_id = Some(run_id.to_owned());
        self.ring.running = true;
    }

    pub fn apply_ring_start_failed(&mut self, err: &str) {
        self.ring.running = false;
        self.ring.feed.push(RingFeedLine {
            level: SystemLevel::Error,
            text: format!("[error] {err}"),
        });
        self.set_status(SystemLevel::Error, format!("Ring start failed: {err}"));
    }

    pub fn apply_ring_undo_result(
        &mut self,
        journal_id: &str,
        res: Result<serde_json::Value, String>,
    ) {
        match res {
            Ok(val) => {
                let undone = val.get("undone").and_then(|v| v.as_u64()).unwrap_or(0);
                let msg = format!("Undid {undone} operation(s) for journal {journal_id}.");
                self.ring
                    .undo_journals
                    .retain(|u| u.journal_id != journal_id);
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Ok,
                    text: msg.clone(),
                });
                self.set_status(SystemLevel::Ok, msg);
            }
            Err(err) => {
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Error,
                    text: format!("Undo failed: {err}"),
                });
                self.set_status(SystemLevel::Error, format!("Undo failed: {err}"));
            }
        }
    }

    pub fn apply_ring_update(&mut self, update: RingStreamUpdate) -> Vec<TuiAction> {
        match update {
            RingStreamUpdate::Event(ev) => self.apply_ring_event(ev),
            RingStreamUpdate::StreamEndedUnexpectedly => {
                self.ring.running = false;
                self.ring.pending_approval = None;
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Error,
                    text: "Ring event stream ended unexpectedly.".to_owned(),
                });
                self.set_status(SystemLevel::Error, "Ring stream ended unexpectedly.");
                vec![TuiAction::RefreshSnapshot]
            }
        }
    }

    pub fn apply_ring_event(&mut self, ev: RingStreamEvent) -> Vec<TuiAction> {
        let mut actions = Vec::new();
        match ev {
            RingStreamEvent::RunStarted { run_id, user, .. } => {
                self.ring.run_id = Some(run_id.clone());
                self.ring.run_user = user.clone();
                self.ring.running = true;
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Info,
                    text: format!("ring {run_id} · {user} · air-gapped"),
                });
            }
            RingStreamEvent::Route { kind, recipes, .. } => {
                let route_txt = if recipes.is_empty() {
                    format!("route  {kind}")
                } else {
                    format!("route  {kind} {}", recipes.join(", "))
                };
                self.ring.route_line = Some(route_txt.clone());
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Info,
                    text: route_txt,
                });
            }
            RingStreamEvent::Plan { plan, .. } => {
                self.ring.plan = Some(*plan);
            }
            RingStreamEvent::StepStarted { step_id, title, .. } => {
                if let Some(ref mut plan) = self.ring.plan {
                    if let Some(st) = plan.steps.iter_mut().find(|s| s.id == step_id) {
                        st.status = StepStatus::Running;
                    }
                }
                self.set_status(
                    SystemLevel::Info,
                    format!("Ring step running: {}", sanitize_terminal_text(&title)),
                );
            }
            RingStreamEvent::Token { delta, .. } => {
                if !self.ring.prose_header_shown {
                    self.ring.prose_header_shown = true;
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Info,
                        text: "ANSWER".to_owned(),
                    });
                }
                self.ring
                    .prose_buf
                    .push_str(&sanitize_multiline_text(&delta));
            }
            RingStreamEvent::ToolCall { .. } | RingStreamEvent::Checkpoint { .. } => {}
            RingStreamEvent::StepResult {
                step_id,
                status,
                summary,
                duration_ms,
                error,
                ..
            } => {
                let mut formatted = format!("  ? {summary}");
                if let Some(ref mut plan) = self.ring.plan {
                    if let Some((idx, st)) = plan
                        .steps
                        .iter_mut()
                        .enumerate()
                        .find(|(_, s)| s.id == step_id)
                    {
                        st.status = status;
                        formatted =
                            format_step_result(idx + 1, status, &st.title, &summary, duration_ms);
                    }
                }
                let lvl = match status {
                    StepStatus::Done => SystemLevel::Ok,
                    StepStatus::Failed | StepStatus::Denied => SystemLevel::Error,
                    _ => SystemLevel::Warn,
                };
                self.ring.feed.push(RingFeedLine {
                    level: lvl,
                    text: formatted,
                });
                if let Some(err_val) = error {
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Error,
                        text: format!(
                            "    error: {}",
                            sanitize_terminal_text(&err_val.to_string())
                        ),
                    });
                }
            }
            RingStreamEvent::Delegation {
                bot_id,
                status,
                task,
                ..
            } => {
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Info,
                    text: format!(
                        "    ↳ {}  {}  {}",
                        sanitize_terminal_text(&bot_id),
                        sanitize_terminal_text(&status),
                        sanitize_terminal_text(&task)
                    ),
                });
            }
            RingStreamEvent::ApprovalRequired(payload) => {
                let tier = payload.tier;
                let req = ApprovalRequest {
                    id: payload.id.clone(),
                    tool: payload.tool.clone(),
                    args: serde_json::json!({
                        "ring": true,
                        "run_id": payload.run_id,
                        "step_id": payload.step_id,
                        "tier": tier,
                        "summary": payload.summary,
                        "preview": payload.preview,
                    }),
                    risk: payload.risk.clone(),
                };
                if !self.pending_approvals.iter().any(|p| p.id == req.id) {
                    self.pending_approvals.push(req);
                }
                // Spec rules 1 & 2: --yes only covers Safe tier in Ring (never Confirm or Strict).
                if self.auto_approve && tier == Tier::Safe {
                    self.set_status(
                        SystemLevel::Info,
                        format!("auto-allowed (safe)  {}", payload.tool),
                    );
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Ok,
                        text: format!("auto-allowed (safe)  {}", payload.tool),
                    });
                    actions.push(TuiAction::DecideApproval {
                        id: payload.id,
                        allow: true,
                    });
                } else {
                    if tier == Tier::Strict {
                        self.set_status(SystemLevel::Warn, "type /send to send this email");
                    } else {
                        self.set_status(
                            SystemLevel::Warn,
                            format!(
                                "Ring approval required ({}): Ctrl+Y Allow / Ctrl+N Deny.",
                                payload.tool
                            ),
                        );
                    }
                    self.ring.pending_approval = Some(*payload);
                }
            }
            RingStreamEvent::ApprovalResolved {
                id, decision, by, ..
            } => {
                if self
                    .ring
                    .pending_approval
                    .as_ref()
                    .is_some_and(|p| p.id == id)
                {
                    self.ring.pending_approval = None;
                }
                self.pending_approvals.retain(|p| p.id != id);
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Info,
                    text: format!("  approval {id}: {decision} ({by})"),
                });
            }
            RingStreamEvent::Artifact {
                run_id,
                id,
                kind,
                path,
                sha256,
                ..
            } => {
                let r_id = run_id
                    .as_deref()
                    .or(self.ring.run_id.as_deref())
                    .unwrap_or("<run_id>");
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Ok,
                    text: format!(
                        "  artifact {kind} {id}   save: sovereign ring show {r_id} --save <dir>"
                    ),
                });
                let mapped_kind = match kind.as_str() {
                    "xlsx" => sovereign_types::ArtifactKind::Xlsx,
                    "docx" => sovereign_types::ArtifactKind::Docx,
                    "pptx" => sovereign_types::ArtifactKind::Pptx,
                    "png" => sovereign_types::ArtifactKind::Png,
                    _ => sovereign_types::ArtifactKind::Text,
                };
                if !self.artifacts.iter().any(|a| a.id == id) {
                    self.artifacts.push(Artifact {
                        id,
                        kind: mapped_kind,
                        path,
                        sha256,
                        owner_user_id: None,
                    });
                }
            }
            RingStreamEvent::Verifier {
                ok, unsupported, ..
            } => {
                if !ok {
                    for u in unsupported {
                        let txt = u.get("text").and_then(|v| v.as_str()).unwrap_or("?");
                        let reason = u
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unverified");
                        self.ring.feed.push(RingFeedLine {
                            level: SystemLevel::Warn,
                            text: format!("  ! unsupported: {txt} ({reason})"),
                        });
                    }
                }
            }
            RingStreamEvent::UndoAvailable {
                run_id,
                journal_id,
                kind,
                label,
                op_count,
                expires_at,
            } => {
                if !self
                    .ring
                    .undo_journals
                    .iter()
                    .any(|j| j.journal_id == journal_id)
                {
                    self.ring.undo_journals.insert(
                        0,
                        RingUndoSummary {
                            journal_id: journal_id.clone(),
                            run_id,
                            kind,
                            label,
                            op_count,
                            created_at: String::new(),
                            expires_at,
                        },
                    );
                }
            }
            RingStreamEvent::Notify {
                title, body, level, ..
            } => {
                let lvl = match level.as_str() {
                    "warning" => SystemLevel::Warn,
                    "success" => SystemLevel::Ok,
                    _ => SystemLevel::Info,
                };
                self.ring.feed.push(RingFeedLine {
                    level: lvl,
                    text: if body.is_empty() {
                        format!("  notify: {title}")
                    } else {
                        format!("  notify: {title} — {body}")
                    },
                });
            }
            RingStreamEvent::Done {
                status,
                summary,
                remaining,
                undo,
                duration_ms,
                ..
            } => {
                self.ring.running = false;
                self.ring.pending_approval = None;
                let net_desc = match self.netmon.as_ref().map(|n| &n.net_status) {
                    Some(NetStatus::Clean) => "0 external connections".to_owned(),
                    Some(NetStatus::LanScoped(v)) => {
                        format!("{} LAN-scoped connections", v.len())
                    }
                    Some(NetStatus::Violation(v)) => {
                        format!("{} external connections", v.len())
                    }
                    Some(NetStatus::MonitorError(_)) | None => "netmon unavailable".to_owned(),
                };
                let secs = (duration_ms as f64 / 1000.0).round() as u64;
                self.ring.feed.push(RingFeedLine {
                    level: if status == "completed" {
                        SystemLevel::Ok
                    } else {
                        SystemLevel::Warn
                    },
                    text: format!("DONE  {status} · {secs}s · {net_desc}"),
                });
                if !summary.trim().is_empty() {
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Info,
                        text: format!("  {}", sanitize_terminal_text(&summary)),
                    });
                }
                for rem in &remaining {
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Warn,
                        text: format!("  not done: {}", sanitize_terminal_text(rem)),
                    });
                }
                for jid in &undo {
                    self.ring.feed.push(RingFeedLine {
                        level: SystemLevel::Info,
                        text: format!("  undo: sovereign ring undo {jid}"),
                    });
                }
                self.ring.done_status = Some(status.clone());
                self.ring.done_summary = Some(summary);
                self.ring.done_remaining = remaining;
                self.set_status(
                    if status == "completed" {
                        SystemLevel::Ok
                    } else {
                        SystemLevel::Warn
                    },
                    format!("Ring run finished: {status}."),
                );
                actions.push(TuiAction::RefreshSnapshot);
            }
            RingStreamEvent::Error { code, message, .. } => {
                self.ring.running = false;
                self.ring.pending_approval = None;
                self.ring.feed.push(RingFeedLine {
                    level: SystemLevel::Error,
                    text: format!("ERROR [{code}] {message}"),
                });
                self.set_status(
                    SystemLevel::Error,
                    format!("Ring error [{code}]: {message}"),
                );
                actions.push(TuiAction::RefreshSnapshot);
            }
        }
        actions
    }
}

pub fn format_role_tag(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Reasoning => "reasoning",
        ModelRole::Code => "code",
        ModelRole::Vision => "vision",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::client::NetmonInfo;
    use sovereign_types::SocketObservation;

    #[test]
    fn ring_done_event_reports_lan_scoped_connections() {
        let mut state = TuiState::new("http://127.0.0.1:7341", false, "lead", false);
        state.netmon = Some(NetmonInfo {
            root_pid: 99,
            net_status: NetStatus::LanScoped(vec![SocketObservation {
                pid: 99,
                protocol: "tcp".to_owned(),
                local_addr: "10.0.0.2:55000".to_owned(),
                remote_addr: "10.0.0.5:587".to_owned(),
            }]),
            observations: Vec::new(),
        });

        let actions = state.apply_ring_update(RingStreamUpdate::Event(RingStreamEvent::Done {
            run_id: "run_1".to_owned(),
            status: "completed".to_owned(),
            summary: "Sent report".to_owned(),
            model_used: "lead".to_owned(),
            audit_seq: 1,
            remaining: Vec::new(),
            undo: Vec::new(),
            duration_ms: 1200,
            model_calls: 1,
        }));
        assert!(!actions.is_empty());
        assert!(state
            .ring
            .feed
            .iter()
            .any(|l| l.text.contains("1 LAN-scoped connections")));
    }
}
