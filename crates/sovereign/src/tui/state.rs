use crate::bots::BotPublic;
use crate::tui::client::{
    ChatStreamUpdate, DaemonSnapshot, DaemonStatusInfo, HealthInfo, IngestReportResponse,
    KbStatusInfo, ModelsInfo, NetmonInfo,
};
use console::Key;
use sovereign_safety::AuditVerifyReport;
use sovereign_types::{ApprovalRequest, Artifact, AuditEvent, KbHit, ModelRole};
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
}

impl TuiTab {
    pub const ALL: [TuiTab; 7] = [
        TuiTab::Chat,
        TuiTab::Knowledge,
        TuiTab::Approvals,
        TuiTab::Artifacts,
        TuiTab::Models,
        TuiTab::Monitor,
        TuiTab::Audit,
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
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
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
        }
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
                self.active_tab = self.active_tab.next();
                self.set_status(
                    SystemLevel::Info,
                    format!(
                        "Switched to [{}] {}.",
                        self.active_tab.number(),
                        self.active_tab.label()
                    ),
                );
                Vec::new()
            }
            Key::BackTab => {
                self.active_tab = self.active_tab.prev();
                self.set_status(
                    SystemLevel::Info,
                    format!(
                        "Switched to [{}] {}.",
                        self.active_tab.number(),
                        self.active_tab.label()
                    ),
                );
                Vec::new()
            }
            _ => {
                if self.active_tab == TuiTab::Chat {
                    self.handle_chat_key(key)
                } else {
                    self.handle_panel_key(key)
                }
            }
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

    fn handle_chat_key(&mut self, key: Key) -> Vec<TuiAction> {
        match key {
            Key::Char('\x02') => {
                // Ctrl+B cycles active bot persona cleanly
                self.cycle_bot();
                Vec::new()
            }
            Key::Char('\x19') => {
                // Ctrl+Y approves top pending approval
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
                // Ctrl+X cancels active streaming chat
                if self.chat_streaming {
                    self.cancel_active_chat()
                } else {
                    Vec::new()
                }
            }
            Key::Char('\x0c') => {
                // Ctrl+L clears transcript
                self.transcript.clear();
                self.chat_scroll_from_bottom = 0;
                self.set_status(SystemLevel::Info, "Transcript cleared.");
                Vec::new()
            }
            Key::Escape => {
                if !self.prompt_input.is_empty() {
                    self.prompt_input.clear();
                    self.history_cursor = None;
                    self.set_status(SystemLevel::Info, "Input cleared.");
                    Vec::new()
                } else if self.chat_streaming {
                    self.cancel_active_chat()
                } else if !self.transcript.is_empty() {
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
                let step = self.chat_last_viewport_rows.saturating_sub(1).max(1);
                let max_scroll = self
                    .chat_last_total_rows
                    .saturating_sub(self.chat_last_viewport_rows);
                self.chat_scroll_from_bottom =
                    (self.chat_scroll_from_bottom + step).min(max_scroll);
                Vec::new()
            }
            Key::PageDown => {
                let step = self.chat_last_viewport_rows.saturating_sub(1).max(1);
                self.chat_scroll_from_bottom = self.chat_scroll_from_bottom.saturating_sub(step);
                Vec::new()
            }
            Key::Home => {
                let max_scroll = self
                    .chat_last_total_rows
                    .saturating_sub(self.chat_last_viewport_rows);
                self.chat_scroll_from_bottom = max_scroll;
                Vec::new()
            }
            Key::End => {
                self.chat_scroll_from_bottom = 0;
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
            Key::Char(c) if ('1'..='7').contains(&c) => {
                if let Some(tab) = TuiTab::from_number((c as u8 - b'0') as usize) {
                    self.active_tab = tab;
                    self.set_status(
                        SystemLevel::Info,
                        format!("Switched to [{}] {}.", tab.number(), tab.label()),
                    );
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
        self.submit_approval_decision(&item.id, allow)
    }

    fn decide_top_pending(&mut self, allow: bool) -> Vec<TuiAction> {
        let Some(item) = self.pending_approvals.first().cloned() else {
            self.set_status(SystemLevel::Warn, "No pending approvals right now.");
            return Vec::new();
        };
        self.submit_approval_decision(&item.id, allow)
    }

    fn submit_approval_decision(&mut self, id: &str, allow: bool) -> Vec<TuiAction> {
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
                    self.active_tab = tab;
                    self.set_status(
                        SystemLevel::Info,
                        format!("Switched to [{}] {}.", tab.number(), tab.label()),
                    );
                } else {
                    self.push_transcript(TranscriptEntry::System {
                        level: SystemLevel::Warn,
                        text: "Usage: /tab <1..7 | chat | knowledge | approvals | artifacts | models | monitor | audit>".to_owned(),
                    });
                }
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
                    self.active_tab = tab;
                    self.set_status(
                        SystemLevel::Info,
                        format!("Switched to [{}] {}.", tab.number(), tab.label()),
                    );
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
}

pub fn format_role_tag(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Reasoning => "reasoning",
        ModelRole::Code => "code",
        ModelRole::Vision => "vision",
    }
}
