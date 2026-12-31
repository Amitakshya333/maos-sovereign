//! Inbox room: Queue (approvals, working, finished), Mail, and Contacts.
//!
//! Port of `split`, `lists`, `picked`, `pick`, and detail scrolling from `prototype/app.mjs`.
//! Enforces S1–S7 in cooperation with `input.rs`:
//! - `shown_card` is set ONLY after title and button row (plus recipient AND subject for emails)
//!   were really drawn inside the visible area.
//! - Unread long email `/send` asks once before going through `input::try_send`.
//! - No "always allow" button.
//! - Never reads the system clock inside `draw()`.

use super::super::canvas::{Canvas, Ink};
use super::super::chrome;
use super::super::dive;
use super::super::face::{self, Pose};
use super::super::kit;
use super::super::msg::{self, CoreFx, Key, Room, Tone};
use super::super::net::Ctx;
use super::super::rows::{self, Ask, AskKind, InboxRow, RunRow};
use super::super::state::{Conn, DeskState};
use super::super::text;
use super::pane;
use crate::cli_output::{sanitize_multiline_text, sanitize_terminal_text};
use crate::daemon_client::core::ApprovalDecisionRequest;
use crate::daemon_client::ring::{InboxResolveRequest, RingStartRunRequest};
use serde_json::Value;
use sovereign_agent::ring::{AutoApprove, RunMode};
use std::collections::{BTreeSet, HashMap, HashSet};

const FINISHED_LIMIT: usize = 10;
/// First row of the roomy queue detail header.
const HEAD_ROOMY: i32 = 5;
const FILES_LIMIT: usize = 200;
const CARD_SETTLE_SECS: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueGroup {
    #[default]
    NeedsYou,
    Working,
    Finished,
}

#[derive(Debug, Clone)]
enum QueueItem {
    Ask(Box<Ask>),
    Working(RunRow),
    Finished {
        id: String,
        who: String,
        title: String,
        note: String,
        at: Option<String>,
        thread_id: Option<String>,
        doc: String,
    },
}

impl QueueItem {
    fn id(&self) -> &str {
        match self {
            QueueItem::Ask(a) => &a.id,
            QueueItem::Working(r) => &r.run_id,
            QueueItem::Finished { id, .. } => id,
        }
    }

    fn group(&self) -> QueueGroup {
        match self {
            QueueItem::Ask(_) => QueueGroup::NeedsYou,
            QueueItem::Working(_) => QueueGroup::Working,
            QueueItem::Finished { .. } => QueueGroup::Finished,
        }
    }

    fn who(&self) -> &str {
        match self {
            QueueItem::Ask(a) => &a.who,
            QueueItem::Working(_) => "lead",
            QueueItem::Finished { who, .. } => who,
        }
    }

    fn title(&self) -> &str {
        match self {
            QueueItem::Ask(a) => &a.title,
            QueueItem::Working(r) => {
                if r.summary.is_empty() {
                    &r.prompt
                } else {
                    &r.summary
                }
            }
            QueueItem::Finished { title, .. } => title,
        }
    }

    fn note(&self) -> &str {
        match self {
            QueueItem::Ask(a) => &a.note,
            QueueItem::Working(r) => r.stage.as_deref().unwrap_or("Working"),
            QueueItem::Finished { note, .. } => note,
        }
    }

    fn at(&self) -> Option<&str> {
        match self {
            QueueItem::Ask(a) => a.at.as_deref(),
            QueueItem::Working(r) => r.created_at.as_deref(),
            QueueItem::Finished { at, .. } => at.as_deref(),
        }
    }

    fn warn_note(&self) -> bool {
        matches!(
            self,
            QueueItem::Ask(a)
                if matches!(a.kind, AskKind::Email | AskKind::DiveRun | AskKind::DiveAction)
                    || a.card
                        .as_ref()
                        .is_some_and(|c| c.tier == crate::tui::shell::approval_card::ApprovalTier::Strict)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailAttachment {
    pub name: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailMessage {
    pub id: String,
    pub folder: String,
    pub from_address: String,
    pub to_addresses: Vec<String>,
    pub subject: String,
    pub snippet: String,
    pub unread: bool,
    pub sent_at: Option<String>,
    pub has_attachments: bool,
    pub body_text: Option<String>,
    pub attachments: Vec<MailAttachment>,
}

impl MailMessage {
    pub fn from_summary_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let id = opt_str(v, "id")?;
        let to_addresses = v
            .get("to_addresses")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(clean_one)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            id,
            folder: opt_str(v, "folder").unwrap_or_else(|| "inbox".to_owned()),
            from_address: opt_str(v, "from_address").unwrap_or_default(),
            to_addresses,
            subject: opt_str(v, "subject").unwrap_or_else(|| "(no subject)".to_owned()),
            snippet: opt_str(v, "snippet").unwrap_or_default(),
            unread: v.get("unread").and_then(Value::as_bool).unwrap_or(false),
            sent_at: opt_str(v, "sent_at"),
            has_attachments: v
                .get("has_attachments")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            body_text: None,
            attachments: Vec::new(),
        })
    }

    pub fn apply_detail_json(&mut self, v: &Value) {
        let msg_v = v.get("message").unwrap_or(v);
        if let Some(body) = msg_v.get("body_text").and_then(Value::as_str) {
            let clean = sanitize_multiline_text(body);
            self.body_text = Some(clean);
        }
        if let Some(snip) = opt_str(msg_v, "snippet") {
            self.snippet = snip;
        }
        if let Some(arr) = msg_v.get("attachments").and_then(Value::as_array) {
            self.attachments = arr
                .iter()
                .filter_map(|a| {
                    let name = opt_str(a, "name")?;
                    let size = a.get("size").and_then(Value::as_u64);
                    Some(MailAttachment { name, size })
                })
                .collect();
        }
    }

    pub fn sender_name(&self) -> String {
        let raw = self.from_address.trim();
        if let Some((before, _)) = raw.split_once('<') {
            let trimmed = before.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        raw.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub organization: String,
    pub aliases: String,
    pub source: String,
}

impl Contact {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let id = v.get("id").and_then(Value::as_i64).unwrap_or(0);
        let name = opt_str(v, "name").unwrap_or_default();
        let email = opt_str(v, "email").unwrap_or_default();
        if name.is_empty() && email.is_empty() {
            return None;
        }
        let organization = opt_str(v, "organization")
            .or_else(|| opt_str(v, "organisation"))
            .unwrap_or_default();
        Some(Self {
            id,
            name,
            email,
            role: opt_str(v, "role").unwrap_or_default(),
            organization,
            aliases: opt_str(v, "aliases").unwrap_or_default(),
            source: opt_str(v, "source").unwrap_or_default(),
        })
    }

    pub fn subtitle(&self) -> &str {
        if !self.organization.is_empty() {
            &self.organization
        } else if !self.role.is_empty() {
            &self.role
        } else {
            &self.email
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftEdit {
    pub subject: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftEditField {
    Subject,
    Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftEditSession {
    pub approval_id: String,
    pub bound_sha: String,
    pub field: DraftEditField,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct State {
    pub selected_id: Option<String>,
    pub selected_group: QueueGroup,
    pub selected_group_idx: usize,
    pub list_scroll: i32,
    pub now_unix: i64,
    pub unread_lines: i32,
    pub read_to_end: HashSet<(String, String)>,
    pub warned_send: Option<(String, String)>,
    // Per-approval C6-08 controls (file-op exclusions & hash-bound email draft edits)
    pub excluded_ops: HashMap<String, BTreeSet<u32>>,
    pub op_cursor: Option<(String, usize)>,
    pub draft_edits: HashMap<String, (String, DraftEdit)>,
    pub editing_draft: Option<DraftEditSession>,
    // Mail tab
    pub mail_folder: String,
    pub mail_messages: Vec<MailMessage>,
    pub mail_selected: Option<String>,
    pub mail_loading: bool,
    pub mail_loaded: bool,
    pub mail_error: Option<String>,
    pub mail_scroll: i32,
    // Contacts tab
    pub contacts: Vec<Contact>,
    pub contact_selected: Option<String>,
    pub contact_filter: String,
    pub contact_filtering: bool,
    pub contacts_loading: bool,
    pub contacts_loaded: bool,
    pub contacts_error: Option<String>,
    pub contact_scroll: i32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            selected_id: None,
            selected_group: QueueGroup::NeedsYou,
            selected_group_idx: 0,
            list_scroll: 0,
            now_unix: 0,
            unread_lines: 0,
            read_to_end: HashSet::new(),
            warned_send: None,
            excluded_ops: HashMap::new(),
            op_cursor: None,
            draft_edits: HashMap::new(),
            editing_draft: None,
            mail_folder: "inbox".to_owned(),
            mail_messages: Vec::new(),
            mail_selected: None,
            mail_loading: false,
            mail_loaded: false,
            mail_error: None,
            mail_scroll: 0,
            contacts: Vec::new(),
            contact_selected: None,
            contact_filter: String::new(),
            contact_filtering: false,
            contacts_loading: false,
            contacts_loaded: false,
            contacts_error: None,
            contact_scroll: 0,
        }
    }
}

impl State {
    pub fn clear_approval_extras(&mut self, approval_id: &str) {
        self.excluded_ops.remove(approval_id);
        self.draft_edits.remove(approval_id);
        if self
            .op_cursor
            .as_ref()
            .is_some_and(|(id, _)| id == approval_id)
        {
            self.op_cursor = None;
        }
        if self
            .editing_draft
            .as_ref()
            .is_some_and(|ed| ed.approval_id == approval_id)
        {
            self.editing_draft = None;
        }
    }

    pub fn toggle_op(&mut self, approval_id: &str, op_idx: u32) {
        let set = self.excluded_ops.entry(approval_id.to_owned()).or_default();
        if !set.remove(&op_idx) {
            set.insert(op_idx);
        }
    }

    pub fn is_op_excluded(&self, approval_id: &str, op_idx: u32) -> bool {
        self.excluded_ops
            .get(approval_id)
            .is_some_and(|s| s.contains(&op_idx))
    }
}

/// Ordered op indices for a `file_ops` approval card (uses daemon `op.idx`, falling back to position).
pub fn file_op_indices(ask: &Ask) -> Vec<u32> {
    let Some(ops) = ask
        .card
        .as_ref()
        .and_then(|c| c.preview.get("ops"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    ops.iter()
        .enumerate()
        .map(|(pos, op)| {
            op.get("idx")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(pos as u32)
        })
        .collect()
}

pub fn active_exclude_ops(s: &DeskState, approval_id: &str) -> Vec<u32> {
    s.inbox
        .excluded_ops
        .get(approval_id)
        .map(|set| set.iter().copied().collect())
        .unwrap_or_default()
}

pub fn all_ops_excluded(s: &DeskState, ask: &Ask) -> bool {
    if ask.kind != AskKind::Files {
        return false;
    }
    let Some(card) = ask.card.as_ref() else {
        return false;
    };
    let truncated = card
        .preview
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if truncated {
        return false;
    }
    let indices = file_op_indices(ask);
    !indices.is_empty()
        && indices
            .iter()
            .all(|idx| s.inbox.is_op_excluded(&card.approval_id, *idx))
}

/// Return draft edits JSON only when bound to the card's current `draft_sha256` (S3/S6).
/// Stale edits from an older hash are dropped immediately.
pub fn active_draft_edits(
    s: &mut DeskState,
    approval_id: &str,
    current_sha: Option<&str>,
) -> Option<Value> {
    let Some((bound_sha, _)) = s.inbox.draft_edits.get(approval_id) else {
        return None;
    };
    if current_sha != Some(bound_sha.as_str()) {
        s.inbox.draft_edits.remove(approval_id);
        return None;
    }
    let (_, edit) = s.inbox.draft_edits.get(approval_id)?;
    let mut map = serde_json::Map::new();
    if let Some(ref subj) = edit.subject {
        map.insert("subject".to_owned(), Value::String(subj.clone()));
    }
    if let Some(ref body) = edit.body {
        map.insert("body".to_owned(), Value::String(body.clone()));
    }
    if map.is_empty() {
        None
    } else {
        Some(Value::Object(map))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    SelectQueue { id: String, open_detail: bool },
    MailFolder(String),
    SelectMail { id: String, open_detail: bool },
    SelectContact { id: String, open_detail: bool },
    ReplyMail,
    ToggleOp { approval_id: String, op_idx: u32 },
    EditDraft,
    Back,
}

#[derive(Debug, Clone)]
pub enum Fx {
    LoadMail {
        folder: String,
    },
    LoadMailDetail {
        id: String,
        mark_read: bool,
    },
    LoadContacts,
    ReviseApproval {
        approval_id: String,
        thread_id: Option<String>,
        bot_id: String,
        text: String,
    },
    AnswerMessage {
        item_id: String,
        text: String,
    },
    SendMessage {
        thread_id: Option<String>,
        bot_id: String,
        text: String,
    },
}

#[derive(Debug, Clone)]
pub enum Msg {
    MailLoaded {
        folder: String,
        messages: Vec<MailMessage>,
    },
    MailError {
        folder: String,
        error: String,
    },
    MailDetailLoaded {
        id: String,
        detail: Value,
        marked_read: bool,
    },
    ContactsLoaded(Vec<Contact>),
    ContactsError(String),
    ActionFinished {
        toast: String,
        tone: Tone,
        refresh: bool,
    },
}

fn clean_one(raw: &str) -> String {
    sanitize_terminal_text(raw).trim().to_owned()
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(clean_one)
        .filter(|s| !s.is_empty())
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn split_dir_file(path: &str) -> (String, String) {
    let norm = path.replace('\\', "/");
    match norm.rsplit_once('/') {
        Some((dir, file)) if !file.is_empty() => (dir.to_owned(), file.to_owned()),
        _ => (String::new(), norm),
    }
}

fn json_addr_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => {
            let c = clean_one(s);
            if c.is_empty() {
                Vec::new()
            } else {
                vec![c]
            }
        }
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(clean_one)
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn email_field<'a>(
    card: &'a crate::tui::shell::approval_card::BoundApprovalCard,
    key: &str,
) -> Option<&'a Value> {
    card.preview.get(key)
}

fn collect_unsupported_claims(ask: &Ask) -> Vec<String> {
    let Some(ref card) = ask.card else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for candidate in [
        card.preview.pointer("/verifier/unsupported"),
        card.preview.get("unsupported"),
    ] {
        if let Some(arr) = candidate.and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    let c = clean_one(s);
                    if !c.is_empty() && !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
        }
    }
    out
}

fn send_delay_secs(ask: &Ask) -> u64 {
    ask.card
        .as_ref()
        .and_then(|c| c.preview.get("send_delay_secs"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn format_arg_value(v: &Value) -> String {
    match v {
        Value::String(s) => text::cut(&clean_one(s), 200),
        Value::Array(arr) => format!("{} entries", arr.len()),
        Value::Object(map) => format!("{} entries", map.len()),
        Value::Null => "none".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
    }
}

/// Build the full detail document for `text::doc`. Every daemon string goes through `text::plain`.
pub fn detail_doc(ask: &Ask) -> String {
    detail_doc_with_edits(ask, None)
}

/// Build the full detail document, applying any hash-bound local email draft edit verbatim.
pub fn detail_doc_with_edits(ask: &Ask, edits: Option<&DraftEdit>) -> String {
    let mut lines: Vec<String> = Vec::new();

    match ask.kind {
        AskKind::Email => {
            if let Some(ref card) = ask.card {
                let to_list = if !card.to_addrs.is_empty() {
                    card.to_addrs.clone()
                } else {
                    json_addr_list(email_field(card, "to"))
                };
                if !to_list.is_empty() {
                    lines.push(format!("= To|{}", text::plain(&to_list.join(", "))));
                }
                let cc_list = json_addr_list(email_field(card, "cc"));
                if !cc_list.is_empty() {
                    lines.push(format!("= Cc|{}", text::plain(&cc_list.join(", "))));
                }
                if let Some(ref from) = card.from_addr {
                    lines.push(format!("= From|{}", text::plain(from)));
                }
                let subj_opt = edits
                    .and_then(|e| e.subject.as_ref())
                    .or(card.subject.as_ref());
                if let Some(subj) = subj_opt {
                    lines.push(format!("= Subject|{}", text::plain(subj)));
                }
                if edits.is_some() {
                    lines.push("Edited locally · type /send to send".to_owned());
                }
                lines.push(String::new());
                let raw_body = edits
                    .and_then(|e| e.body.clone())
                    .or_else(|| {
                        card.preview
                            .get("body")
                            .and_then(Value::as_str)
                            .map(sanitize_multiline_text)
                    })
                    .or_else(|| card.body_preview.clone())
                    .unwrap_or_default();
                for bl in text::plain(&raw_body).split('\n') {
                    lines.push(bl.to_owned());
                }
                if let Some(atts) = card.preview.get("attachments").and_then(Value::as_array) {
                    if !atts.is_empty() {
                        lines.push(String::new());
                    }
                    for att in atts {
                        let name = opt_str(att, "name").unwrap_or_else(|| "file".to_owned());
                        let size_s = att
                            .get("size")
                            .and_then(Value::as_u64)
                            .map(format_bytes)
                            .unwrap_or_default();
                        let row = if size_s.is_empty() {
                            format!("Attached: {name}")
                        } else {
                            format!("Attached: {name}, {size_s}")
                        };
                        lines.push(text::plain(&row));
                    }
                }
                let delay = send_delay_secs(ask);
                if delay > 0 {
                    lines.push(String::new());
                    lines.push(format!("Sends {delay} seconds after you confirm."));
                }
            }
        }
        AskKind::Files => {
            if let Some(ref card) = ask.card {
                let mut conflicts = Vec::new();
                let mut regular = Vec::new();
                if let Some(ops) = card.preview.get("ops").and_then(Value::as_array) {
                    for op in ops {
                        let from_s = opt_str(op, "from").unwrap_or_default();
                        let to_s = opt_str(op, "to").unwrap_or_default();
                        let (_, from_name) = split_dir_file(&from_s);
                        let (to_dir, _) = split_dir_file(&to_s);
                        let conflict = op
                            .get("conflict")
                            .is_some_and(|c| !c.is_null() && c.as_str() != Some(""));
                        let entry = if conflict {
                            format!("{from_name} → {to_dir}  already exists")
                        } else {
                            format!("{from_name} → {to_dir}")
                        };
                        if conflict {
                            conflicts.push(entry);
                        } else {
                            regular.push(entry);
                        }
                    }
                }
                let all_entries: Vec<String> = conflicts.into_iter().chain(regular).collect();
                let shown = all_entries.len().min(FILES_LIMIT);
                for entry in all_entries.into_iter().take(FILES_LIMIT) {
                    lines.push(text::plain(&entry));
                }
                let truncated = card
                    .preview
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if truncated {
                    let total = card
                        .preview
                        .pointer("/counts/move")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            card.preview
                                .get("ops")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                        })
                        .unwrap_or(0);
                    let hidden = total.saturating_sub(shown as u64);
                    lines.push(String::new());
                    if hidden > 0 {
                        lines.push(format!(
                            "The list is longer than this. {total} files in total. {hidden} not shown."
                        ));
                    } else {
                        lines.push(format!(
                            "The list is longer than this. {total} files in total."
                        ));
                    }
                }
            }
        }
        AskKind::Memory => {
            if let Some(ref card) = ask.card {
                let arr = card
                    .preview
                    .get("entries")
                    .or_else(|| card.preview.get("items"))
                    .or_else(|| card.preview.get("changes"))
                    .and_then(Value::as_array);
                if let Some(items) = arr {
                    for item in items {
                        let key = opt_str(item, "key")
                            .or_else(|| opt_str(item, "name"))
                            .or_else(|| opt_str(item, "fact"))
                            .unwrap_or_else(|| "item".to_owned());
                        let val = opt_str(item, "value")
                            .or_else(|| opt_str(item, "content"))
                            .or_else(|| opt_str(item, "text"))
                            .unwrap_or_default();
                        lines.push(format!("- {}: {}", text::plain(&key), text::plain(&val)));
                    }
                } else if !card.summary.is_empty() {
                    lines.push(text::plain(&card.summary));
                }
            }
        }
        AskKind::Undo => {
            if let Some(ref card) = ask.card {
                let label = opt_str(&card.preview, "label")
                    .or_else(|| opt_str(&card.preview, "title"))
                    .unwrap_or_else(|| ask.title.clone());
                let ops = card
                    .preview
                    .get("op_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                lines.push(text::plain(&label));
                lines.push(format!("{ops} changes go back to how they were."));
            }
        }
        AskKind::Edit => {
            if let Some(ref card) = ask.card {
                let diff_raw = card
                    .preview
                    .get("diff_preview")
                    .or_else(|| card.preview.get("diff"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !diff_raw.is_empty() {
                    let clean_diff = sanitize_multiline_text(diff_raw);
                    for dl in clean_diff.split('\n') {
                        lines.push(dl.to_owned());
                    }
                } else if !card.summary.is_empty() {
                    lines.push(text::plain(&card.summary));
                }
            }
        }
        AskKind::Command => {
            if let Some(ref card) = ask.card {
                let cmd = card
                    .preview
                    .get("argv")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(clean_one)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .or_else(|| opt_str(&card.preview, "cmd"))
                    .or_else(|| opt_str(&card.preview, "command"))
                    .unwrap_or_default();
                if !cmd.is_empty() {
                    lines.push("```".to_owned());
                    lines.push(cmd);
                    lines.push("```".to_owned());
                }
                if let Some(cwd) = opt_str(&card.preview, "cwd") {
                    lines.push(text::plain(&format!("In {cwd}")));
                }
                if let Some(notice) = opt_str(&card.preview, "notice") {
                    lines.push(text::plain(&notice));
                }
            }
        }
        AskKind::DiveRun | AskKind::DiveAction => {
            if let Some(ref card) = ask.card {
                if !card.summary.is_empty() {
                    lines.push(text::plain(&card.summary));
                }
                if let Some(app) =
                    opt_str(&card.preview, "target_app").or_else(|| opt_str(&card.preview, "app"))
                {
                    lines.push(text::plain(&format!("App: {app}")));
                }
                if let Some(reason) = opt_str(&card.preview, "reason") {
                    lines.push(text::plain(&reason));
                }
            }
        }
        AskKind::Step => {
            if let Some(ref card) = ask.card {
                if !card.summary.is_empty() {
                    lines.push(text::plain(&card.summary));
                }
                if let Some(obj) = card.preview.as_object() {
                    for (k, v) in obj {
                        if matches!(
                            k.as_str(),
                            "kind" | "tier" | "summary" | "policy" | "verifier"
                        ) {
                            continue;
                        }
                        let val_s = format_arg_value(v);
                        lines.push(format!("{}: {}", text::plain(k), text::plain(&val_s)));
                    }
                }
            }
        }
        AskKind::Message => {
            if !ask.note.is_empty() {
                lines.push(text::plain(&ask.note));
            }
        }
    }

    lines.join("\n")
}

/// At most 4 plain lines for the card in Team.
pub fn detail_lines(ask: &Ask, width: i32) -> Vec<String> {
    let w = width.max(4) as usize;
    if ask.kind == AskKind::Email {
        let mut out = Vec::with_capacity(4);
        if let Some(ref card) = ask.card {
            let to = if !card.to_addrs.is_empty() {
                card.to_addrs.join(", ")
            } else {
                json_addr_list(email_field(card, "to")).join(", ")
            };
            out.push(text::cut(&format!("To: {to}"), w));
            let subj = card.subject.as_deref().unwrap_or("");
            out.push(text::cut(&format!("Subject: {subj}"), w));
            let first_body = card
                .preview
                .get("body")
                .and_then(Value::as_str)
                .map(sanitize_multiline_text)
                .or_else(|| card.body_preview.clone())
                .unwrap_or_default()
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_owned();
            if !first_body.is_empty() {
                out.push(text::cut(&first_body, w));
            }
        }
        out.push(text::cut("Read it in Inbox", w));
        out.truncate(4);
        return out;
    }

    let doc = detail_doc(ask);
    let mut out = Vec::new();
    for raw in doc.lines() {
        let t = raw.trim();
        if t.is_empty() || t == "```" {
            continue;
        }
        let cleaned = if let Some(rest) = t.strip_prefix("= ") {
            if let Some((k, v)) = rest.split_once('|') {
                format!("{k}: {v}")
            } else {
                rest.to_owned()
            }
        } else if let Some(rest) = t.strip_prefix("- ") {
            rest.to_owned()
        } else if let Some(rest) = t.strip_prefix("# ") {
            rest.to_owned()
        } else {
            t.to_owned()
        };
        let stripped = cleaned.replace('\u{2060}', "");
        out.push(text::cut(&stripped, w));
        if out.len() >= 4 {
            break;
        }
    }
    out
}

fn finished_items(s: &DeskState) -> Vec<QueueItem> {
    let mut fyi_run_ids = HashSet::new();
    let mut items: Vec<QueueItem> = Vec::new();

    for row in &s.data.fyi {
        if let Some(ref rid) = row.run_id {
            fyi_run_ids.insert(rid.clone());
        }
        let who = resolve_row_who(row, s);
        let mut doc = String::new();
        if !row.title.is_empty() {
            doc.push_str(&format!("# {}\n\n", text::plain(&row.title)));
        }
        if !row.summary.is_empty() {
            doc.push_str(&text::plain(&row.summary));
        }
        items.push(QueueItem::Finished {
            id: row.item_id.clone(),
            who,
            title: row.title.clone(),
            note: row.summary.clone(),
            at: row.created_at.clone(),
            thread_id: row.thread_id.clone(),
            doc,
        });
    }

    for run in &s.data.runs {
        if run.is_live() || fyi_run_ids.contains(&run.run_id) {
            continue;
        }
        let who = run
            .thread_id
            .as_deref()
            .and_then(|tid| s.data.threads.iter().find(|t| t.thread_id == tid))
            .map(|t| {
                if t.who.is_empty() {
                    rows::infer_coworker_id(&t.title, &s.data.crew)
                } else {
                    t.who.clone()
                }
            })
            .unwrap_or_else(|| rows::infer_coworker_id(&run.prompt, &s.data.crew));
        let title = if !run.prompt.is_empty() {
            run.prompt.clone()
        } else {
            run.summary.clone()
        };
        let note = if !run.summary.is_empty() {
            run.summary.clone()
        } else {
            run.status.clone()
        };
        let doc = if !run.summary.is_empty() {
            format!("# {}\n\n{}", text::plain(&title), text::plain(&run.summary))
        } else {
            format!("# {}", text::plain(&title))
        };
        items.push(QueueItem::Finished {
            id: run.run_id.clone(),
            who,
            title,
            note,
            at: run.finished_at.clone().or_else(|| run.created_at.clone()),
            thread_id: run.thread_id.clone(),
            doc,
        });
    }

    items.sort_by(|a, b| match (b.at(), a.at()) {
        (Some(tb), Some(ta)) => tb.cmp(ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    items.truncate(FINISHED_LIMIT);
    items
}

fn resolve_row_who(row: &InboxRow, s: &DeskState) -> String {
    if let Some(ref tid) = row.thread_id {
        if let Some(t) = s.data.threads.iter().find(|t| &t.thread_id == tid) {
            if !t.who.is_empty() {
                return t.who.clone();
            }
            return rows::infer_coworker_id(&t.title, &s.data.crew);
        }
    }
    if let Some(ref rid) = row.routine_id {
        if let Some(r) = s.data.routines.iter().find(|r| &r.id == rid) {
            return r.bot_id.clone();
        }
    }
    "lead".to_owned()
}

fn build_queue_groups(s: &DeskState) -> (Vec<QueueItem>, Vec<QueueItem>, Vec<QueueItem>) {
    // Needs you: newest first (data.asks is oldest first).
    let mut needs_you: Vec<QueueItem> = s
        .data
        .asks
        .iter()
        .map(|a| QueueItem::Ask(Box::new(a.clone())))
        .collect();
    needs_you.sort_by(|a, b| match (b.at(), a.at()) {
        (Some(tb), Some(ta)) => tb.cmp(ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });

    // Working: runs with status == "running", newest first.
    let mut working: Vec<RunRow> = s
        .data
        .runs
        .iter()
        .filter(|r| r.status == "running")
        .cloned()
        .collect();
    working.sort_by(
        |a, b| match (b.created_at.as_deref(), a.created_at.as_deref()) {
            (Some(tb), Some(ta)) => tb.cmp(ta),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    let working_items = working.into_iter().map(QueueItem::Working).collect();

    let finished = finished_items(s);
    (needs_you, working_items, finished)
}

fn lists(s: &DeskState) -> Vec<(&'static str, Vec<QueueItem>)> {
    let (needs, working, finished) = build_queue_groups(s);
    let mut out = vec![("Needs you", needs)];
    if !working.is_empty() {
        out.push(("Working", working));
    }
    if !finished.is_empty() {
        out.push(("Finished", finished));
    }
    out
}

fn flat_queue(s: &DeskState) -> Vec<QueueItem> {
    let (needs, working, finished) = build_queue_groups(s);
    let mut out = Vec::with_capacity(needs.len() + working.len() + finished.len());
    out.extend(needs);
    out.extend(working);
    out.extend(finished);
    out
}

fn picked<'a>(s: &mut DeskState, flat: &'a [QueueItem]) -> Option<&'a QueueItem> {
    if flat.is_empty() {
        s.inbox.selected_id = None;
        return None;
    }
    if let Some(ref sel_id) = s.inbox.selected_id {
        if let Some((idx, item)) = flat.iter().enumerate().find(|(_, it)| it.id() == sel_id) {
            s.inbox.selected_group = item.group();
            s.inbox.selected_group_idx = flat[..idx]
                .iter()
                .filter(|x| x.group() == item.group())
                .count();
            return Some(item);
        }
    }
    // Previously selected item was settled: select next item in its group.
    let same_group: Vec<&QueueItem> = flat
        .iter()
        .filter(|it| it.group() == s.inbox.selected_group)
        .collect();
    let chosen = if !same_group.is_empty() {
        let i = s.inbox.selected_group_idx.min(same_group.len() - 1);
        same_group[i]
    } else {
        &flat[0]
    };
    s.inbox.selected_id = Some(chosen.id().to_owned());
    s.inbox.selected_group = chosen.group();
    let pos = flat
        .iter()
        .position(|it| it.id() == chosen.id())
        .unwrap_or(0);
    s.inbox.selected_group_idx = flat[..pos]
        .iter()
        .filter(|x| x.group() == chosen.group())
        .count();
    Some(chosen)
}

fn pick_queue_index(s: &mut DeskState, flat: &[QueueItem], idx: usize) {
    if flat.is_empty() {
        return;
    }
    let clamped = idx.min(flat.len() - 1);
    let item = &flat[clamped];
    let id = item.id().to_owned();
    if s.inbox.selected_id.as_deref() != Some(id.as_str()) {
        s.scroll = 0;
        s.inbox.unread_lines = 0;
    }
    s.inbox.selected_id = Some(id);
    s.inbox.selected_group = item.group();
    s.inbox.selected_group_idx = flat[..clamped]
        .iter()
        .filter(|x| x.group() == item.group())
        .count();
}

fn filtered_contacts(s: &DeskState) -> Vec<&Contact> {
    let q = s.inbox.contact_filter.trim().to_ascii_lowercase();
    s.inbox
        .contacts
        .iter()
        .filter(|c| {
            if q.is_empty() {
                return true;
            }
            c.name.to_ascii_lowercase().contains(&q)
                || c.email.to_ascii_lowercase().contains(&q)
                || c.organization.to_ascii_lowercase().contains(&q)
                || c.role.to_ascii_lowercase().contains(&q)
                || c.aliases.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

fn format_ago(at: Option<&str>, now_unix: i64) -> String {
    let Some(ts) = at else {
        return String::new();
    };
    if now_unix > 0 {
        rows::ago(ts, now_unix)
    } else {
        rows::clock(ts)
    }
}

/// Render Inbox's own `split` list-and-detail layout (not shared with Library).
pub fn draw(c: &mut Canvas<msg::Act>, s: &mut DeskState) {
    let tab = s.tab[Room::Inbox.idx()].min(2);
    split(c, s, tab);
}

fn split(c: &mut Canvas<msg::Act>, s: &mut DeskState, tab: usize) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let one = w < 84;
    let lw = if !one {
        50.min((w as f64 * 0.36).floor() as i32)
    } else if s.open {
        0
    } else {
        w
    };

    if lw > 0 {
        let bg = if lw < w { tones.side } else { tones.canvas };
        c.fill(0, 1, lw, h - 2, bg);
        pane::frame(c, lw);
        let tab_items: Vec<(&str, msg::Act)> = Room::Inbox
            .tabs()
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, msg::Act::Tab(Room::Inbox, i)))
            .collect();
        kit::tabs(c, 3, 2, &tab_items, tab, tones.accent);
    } else {
        pane::frame(c, 0);
    }

    match tab {
        0 => draw_queue_split(c, s, lw, one),
        1 => draw_mail_split(c, s, lw, one),
        _ => draw_contacts_split(c, s, lw, one),
    }
}

fn draw_queue_split(c: &mut Canvas<msg::Act>, s: &mut DeskState, lw: i32, one: bool) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let flat = flat_queue(s);
    let sel_item = picked(s, &flat).cloned();
    let sel_id = sel_item.as_ref().map(|it| it.id().to_owned());

    // Left list pane
    if lw > 0 {
        let groups = lists(s);
        let fb = if h >= 32 { 3 } else { 2 };
        let list_top = 5i32;
        let list_bot = h - 3;
        let view_h = (list_bot - list_top).max(1);

        // Build virtual rows to calculate selected item Y and scroll offset.
        enum RowEntry {
            Gap,
            Header(&'static str, usize),
            Empty,
            Item { item: QueueItem, tall: i32 },
        }
        let mut entries: Vec<RowEntry> = Vec::new();
        let mut sel_range: Option<(i32, i32)> = None;
        let mut vy = 0i32;

        for (gi, (hdr, items)) in groups.into_iter().enumerate() {
            if gi > 0 {
                entries.push(RowEntry::Gap);
                vy += 1;
            }
            entries.push(RowEntry::Header(hdr, items.len()));
            vy += 2;
            if items.is_empty() {
                entries.push(RowEntry::Empty);
                vy += 1;
                continue;
            }
            for item in items {
                let tall = fb;
                if sel_id.as_deref() == Some(item.id()) {
                    sel_range = Some((vy, vy + tall));
                }
                entries.push(RowEntry::Item { item, tall });
                vy += tall + 1;
            }
        }
        let total_h = vy;
        let max_scroll = (total_h - view_h).max(0);
        if let Some((sy0, sy1)) = sel_range {
            if sy0 - 1 < s.inbox.list_scroll {
                s.inbox.list_scroll = (sy0 - 1).max(0);
            } else if sy1 > s.inbox.list_scroll + view_h {
                s.inbox.list_scroll = (sy1 - view_h).max(0);
            }
        }
        s.inbox.list_scroll = s.inbox.list_scroll.clamp(0, max_scroll);
        let off = s.inbox.list_scroll;

        let mut cy = list_top - off;
        for entry in entries {
            match entry {
                RowEntry::Gap => {
                    cy += 1;
                }
                RowEntry::Header(hdr, n) => {
                    if cy >= list_top && cy < list_bot {
                        pane::section(c, 3, cy, lw - 6, hdr, Some(n));
                    }
                    cy += 2;
                }
                RowEntry::Empty => {
                    let ey = cy;
                    if ey >= list_top && ey < list_bot {
                        c.put(3, ey, "Nothing needs you.", tones.muted, Ink::default());
                    }
                    cy += 2;
                }
                RowEntry::Item { item, tall } => {
                    let on = sel_id.as_deref() == Some(item.id());
                    let fx = fb + 6;
                    if cy >= list_top && cy + tall <= list_bot {
                        if on {
                            kit::soft(c, 1, cy - 1, lw - 2, tall + 2, tones.raised);
                        }
                        let who = item.who();
                        let looks = s
                            .data
                            .mate(who)
                            .map(|m| m.looks)
                            .unwrap_or_else(|| face::looks_for(who));
                        let name = s.data.mate_name(who);
                        let pose = Pose {
                            look: if on { Some((0.8, 0.0)) } else { None },
                            still: s.still,
                            ..Pose::default()
                        };
                        s.faces
                            .draw(c, 2, cy, fb + 3, fb, &name, looks, s.now, pose);

                        let ago_s = format_ago(item.at(), s.inbox.now_unix);
                        let ago_w = text::len(&ago_s) as i32;
                        let title_max = (lw - fx - 4 - ago_w).max(1) as usize;
                        c.put(
                            fx,
                            cy,
                            &text::cut(item.title(), title_max),
                            if on { tones.text } else { tones.text2 },
                            Ink {
                                bold: on,
                                ..Ink::default()
                            },
                        );
                        if !ago_s.is_empty() {
                            c.put(lw - 3 - ago_w, cy, &ago_s, tones.muted, Ink::default());
                        }
                        let note_col = if item.warn_note() {
                            tones.warn
                        } else {
                            tones.muted
                        };
                        let note_max = (lw - fx - 5).max(1) as usize;
                        c.put(
                            fx,
                            cy + 1,
                            &text::cut(item.note(), note_max),
                            note_col,
                            Ink::default(),
                        );
                        match item {
                            QueueItem::Working(_) => {
                                c.put(
                                    lw - 4,
                                    cy + 1,
                                    kit::spin(s.now, s.still),
                                    tones.accent_text,
                                    Ink::default(),
                                );
                            }
                            QueueItem::Finished { .. } => {
                                c.put(lw - 4, cy + 1, "✓", tones.ok, Ink::default());
                            }
                            QueueItem::Ask(_) => {}
                        }
                        c.hit(
                            0,
                            cy - 1,
                            lw,
                            tall + 1,
                            msg::Act::Inbox(Act::SelectQueue {
                                id: item.id().to_owned(),
                                open_detail: one,
                            }),
                        );
                    }
                    cy += tall + 1;
                }
            }
        }
    }

    if lw >= w {
        chrome::hints(
            c,
            &[
                ("↑↓", "move"),
                ("← →", "section"),
                ("enter", "open"),
                ("ctrl k", "anything"),
            ],
        );
        return;
    }

    // Right detail pane
    let (x, dw) = detail_box(w, lw);
    let (composer_who, composer_hint, is_strict_email) = match &sel_item {
        Some(QueueItem::Ask(a)) => {
            let strict = a.kind == AskKind::Email;
            let hint = if strict {
                "Type /send, or say what to change…".to_owned()
            } else {
                let nm = s.data.mate_name(&a.who);
                format!("Reply to {nm}, or hand off something new…")
            };
            (a.who.clone(), hint, strict)
        }
        Some(it) => {
            let nm = s.data.mate_name(it.who());
            (
                it.who().to_owned(),
                format!("Reply to {nm}, or hand off something new…"),
                false,
            )
        }
        None => (
            "lead".to_owned(),
            "Reply to Ring, or hand off something new…".to_owned(),
            false,
        ),
    };

    let bottom = chrome::composer(c, s, x, h - 2, dw, Some(&composer_who), &composer_hint) - 1;

    let Some(ref item) = sel_item else {
        pane::empty(
            c,
            x,
            5,
            dw,
            bottom - 5,
            "Nothing needs you.",
            "Questions, approvals and finished work open here.",
            &[],
        );
        chrome::hints(
            c,
            &[("↑↓", "move"), ("← →", "section"), ("ctrl k", "anything")],
        );
        return;
    };

    let ask_ref = match item {
        QueueItem::Ask(a) => Some(a.as_ref()),
        _ => None,
    };
    let is_email = ask_ref.is_some_and(|a| a.kind == AskKind::Email);
    let is_strict = ask_ref.is_some_and(|a| {
        a.kind == AskKind::Email
            || a.card
                .as_ref()
                .is_some_and(|cd| cd.tier == crate::tui::shell::approval_card::ApprovalTier::Strict)
    });
    let is_message = ask_ref.is_some_and(|a| a.kind == AskKind::Message);
    let unsupported = ask_ref.map(collect_unsupported_claims).unwrap_or_default();
    let violations: Vec<String> = ask_ref
        .and_then(|a| a.card.as_ref())
        .map(|cd| cd.policy_violations.clone())
        .unwrap_or_default();
    let warn_lines_count = unsupported.len() as i32 + violations.len() as i32;

    let has_acts = ask_ref.is_some();
    // Card layout only when there is height to spare; small panes give every row to the text.
    let card_last = bottom - if has_acts { 4 + warn_lines_count } else { 2 };
    let card = h >= 30 && dw >= 44 && card_last >= 11;
    let last = if card { card_last } else { card_last + 1 };
    let (cx, cw, page_bg) = if card {
        (x + 3, dw - 6, tones.surface)
    } else {
        (x, dw, tones.canvas)
    };

    // Drop stale hash-bound draft edits if the server draft hash changed (S3/S6).
    let active_draft_edit: Option<DraftEdit> = ask_ref.and_then(|a| {
        if a.kind != AskKind::Email {
            return None;
        }
        let cd = a.card.as_ref()?;
        let (bound_sha, edit) = s.inbox.draft_edits.get(&cd.approval_id)?;
        if cd.draft_sha256.as_deref() == Some(bound_sha.as_str()) {
            Some(edit.clone())
        } else {
            s.inbox.draft_edits.remove(&cd.approval_id);
            None
        }
    });
    let editing_this = ask_ref.is_some_and(|a| {
        a.card.as_ref().is_some_and(|cd| {
            s.inbox
                .editing_draft
                .as_ref()
                .is_some_and(|ed| ed.approval_id == cd.approval_id)
        })
    });

    // Build scrollable detail page.
    let doc_src = match item {
        QueueItem::Ask(a) => detail_doc_with_edits(a, active_draft_edit.as_ref()),
        QueueItem::Working(r) => {
            let title = if !r.summary.is_empty() {
                &r.summary
            } else {
                &r.prompt
            };
            let stage = r.stage.as_deref().unwrap_or("Working");
            format!("# {}\n\n{}", text::plain(title), text::plain(stage))
        }
        QueueItem::Finished { doc, .. } => doc.clone(),
    };
    // Reports open with their own title; skip it when the line above already shows it whole.
    let own_title = format!("# {}", text::plain(item.title()));
    let doc_src = match doc_src.strip_prefix(&own_title) {
        Some(rest) if !has_acts && text::len(item.title()) as i32 <= cw => {
            rest.trim_start_matches('\n').to_owned()
        }
        _ => doc_src,
    };

    // Track exact To / Subject row positions inside the detail page for S4 email readability.
    let page_h = (doc_src.lines().count() as i32 * 3 + 32).max(120);
    let mut page: Canvas<msg::Act> = Canvas::new(cw, page_h, page_bg, tones, s.look);
    let (end, to_row, subject_row, files_notice_row) = match ask_ref.map(|a| a.kind) {
        Some(AskKind::Files) => {
            let (end, notice_row) = if let Some(a) = ask_ref {
                render_files_doc_interactive(&mut page, cw, a, s, tones)
            } else {
                render_files_doc(&mut page, cw, &doc_src, tones)
            };
            (end, None, None, notice_row)
        }
        Some(AskKind::Edit) => (
            render_diff_doc(&mut page, cw, &doc_src, tones),
            None,
            None,
            None,
        ),
        Some(AskKind::Email) => {
            if editing_this {
                if let Some(ref sess) = s.inbox.editing_draft {
                    let end = render_draft_editor(&mut page, cw, sess, tones);
                    (end, None, None, None)
                } else {
                    let (end, to_row, subject_row) = render_email_doc(&mut page, cw, &doc_src);
                    (end, to_row, subject_row, None)
                }
            } else {
                let (end, to_row, subject_row) = render_email_doc(&mut page, cw, &doc_src);
                (end, to_row, subject_row, None)
            }
        }
        _ => (
            text::doc(&mut page, 0, 0, cw, &doc_src, f64::MAX),
            None,
            None,
            None,
        ),
    };

    let mut dy = pane::HEAD + 1;
    if one {
        c.put(2, 2, "‹ Queue", tones.muted, Ink::default());
        c.hit(0, 1, 14, 2, msg::Act::Inbox(Act::Back));
    } else {
        let group = match item {
            QueueItem::Ask(_) => "Needs you",
            QueueItem::Working(_) => "Working",
            QueueItem::Finished { .. } => "Finished",
        };
        pane::title(c, x, dw - 12, group);
    }
    let at = format_ago(item.at(), s.inbox.now_unix);
    let at_x = x + dw - text::len(&at) as i32;
    c.put(at_x, 2, &at, tones.muted, Ink::default());

    // Header: face, name, status, title, note.
    let who = item.who();
    let who_name = s.data.mate_name(who);
    let looks = s
        .data
        .mate(who)
        .map(|m| m.looks)
        .unwrap_or_else(|| face::looks_for(who));
    let who_col = face::name_color(&looks, &tones);
    let status_verb = match item {
        QueueItem::Ask(_) => "is waiting for you",
        QueueItem::Working(_) => "is working on this",
        QueueItem::Finished { .. } => "finished this",
    };

    // Rows the card adds above and below the text (top border, bottom border).
    let edge = i32::from(card);
    let roomy = HEAD_ROOMY + 7 + edge + 2 + end <= last + 1;
    if roomy {
        let pose = Pose {
            look: Some((-0.5, 0.6)),
            still: s.still,
            ..Pose::default()
        };
        dy = HEAD_ROOMY;
        s.faces.draw(c, x, dy, 10, 5, &who_name, looks, s.now, pose);
        let bold = Ink {
            bold: true,
            ..Ink::default()
        };
        c.put(x + 13, dy + 1, &who_name, who_col, bold);
        c.put(x + 13, dy + 2, status_verb, tones.muted, Ink::default());
        // The note is often the document's own first line; do not say it twice.
        if item.warn_note() || !doc_src.contains(item.note()) {
            c.put(
                x + 13,
                dy + 3,
                &text::cut(item.note(), (dw - 13).max(1) as usize),
                if item.warn_note() {
                    tones.warn
                } else {
                    tones.muted
                },
                Ink::default(),
            );
        }
        dy += 6;
    } else if dy < bottom {
        let ne = c.put(
            x,
            dy,
            &who_name,
            who_col,
            Ink {
                bold: true,
                ..Ink::default()
            },
        ) + 2;
        let rem_note = (x + dw - ne).max(1) as usize;
        c.put(
            ne,
            dy,
            &text::cut(item.note(), rem_note),
            if item.warn_note() {
                tones.warn
            } else {
                tones.muted
            },
            Ink::default(),
        );
        dy += 1;
    }
    let card_top = dy;
    dy += edge;
    let title_y = dy;
    dy += 2;

    let vh = (last - dy + 1).max(0).min(end);
    let max_scroll = (end - vh).max(0);
    s.scroll = s.scroll.clamp(0, max_scroll);
    if card {
        let foot = if has_acts { 3 + warn_lines_count } else { 1 };
        kit::soft(c, x, card_top, dw, dy + vh + foot - card_top, tones.surface);
        card_rule(c, x, title_y + 1, dw);
        if has_acts {
            card_rule(c, x, dy + vh, dw);
        }
    }
    let mut title_drawn = false;
    if title_y < bottom {
        c.put(
            cx,
            title_y,
            &text::cut(item.title(), cw as usize),
            tones.text,
            Ink {
                bold: true,
                ..Ink::default()
            },
        );
        title_drawn = true;
    }
    if vh > 0 {
        c.blit(&page, s.scroll, cx, dy, vh);
    }

    let more_lines = (end - (s.scroll + vh)).max(0);
    s.inbox.unread_lines = more_lines;
    if is_email && more_lines == 0 {
        if let Some(a) = ask_ref {
            if let Some(sha) = a.card.as_ref().and_then(|cd| cd.draft_sha256.as_ref()) {
                s.inbox.read_to_end.insert((a.id.clone(), sha.clone()));
            }
        }
    }

    if more_lines > 0 && vh > 0 {
        let badge = format!(" pgdn  {more_lines} more lines ");
        let bx = cx + cw - text::len(&badge) as i32;
        c.put(
            bx.max(cx),
            dy + vh - 1,
            &badge,
            tones.text,
            Ink {
                bg: Some(tones.hover),
                ..Ink::default()
            },
        );
    }

    let mut cur_y = dy + vh + 1;
    // Verifier warnings and policy violations above the buttons.
    if has_acts {
        for claim in &unsupported {
            if cur_y >= 2 && cur_y < bottom {
                let line = format!("Not backed by your files: {claim}");
                c.put(
                    cx,
                    cur_y,
                    &text::cut(&line, cw as usize),
                    tones.warn,
                    Ink::default(),
                );
            }
            cur_y += 1;
        }
        for viol in &violations {
            if cur_y >= 2 && cur_y < bottom {
                let line = format!("Blocked by policy: {viol}");
                c.put(
                    cx,
                    cur_y,
                    &text::cut(&line, cw as usize),
                    tones.bad,
                    Ink::default(),
                );
            }
            cur_y += 1;
        }
    }

    let mut btn_drawn = false;
    if has_acts && cur_y >= 2 && cur_y < bottom {
        let blocked = !violations.is_empty();
        if is_message {
            kit::button(c, cx, cur_y, "Clear", "ctrl n", msg::Act::Deny, false);
        } else if is_strict {
            let main_label = if is_email { "Send" } else { "Allow" };
            let main_act = if blocked || editing_this {
                msg::Act::Nothing
            } else {
                msg::Act::SayTypeSend
            };
            let bx = kit::button(c, cx, cur_y, main_label, "type /send", main_act, !blocked && !editing_this);
            let other_label = if is_email { "Keep draft" } else { "Not now" };
            let bx = kit::button(c, bx, cur_y, other_label, "ctrl n", msg::Act::Deny, false);
            if is_email && !blocked && !editing_this {
                kit::button(
                    c,
                    bx,
                    cur_y,
                    "Edit",
                    "e",
                    msg::Act::Inbox(Act::EditDraft),
                    false,
                );
            }
        } else {
            let main_act = if blocked {
                msg::Act::Nothing
            } else {
                msg::Act::Allow
            };
            let bx = kit::button(c, cx, cur_y, "Allow", "ctrl y", main_act, !blocked);
            kit::button(c, bx, cur_y, "Not now", "ctrl n", msg::Act::Deny, false);
        }
        btn_drawn = true;
    }

    // S4: Set shown_card ONLY when title AND buttons were really drawn on screen.
    // For emails, recipient (To) AND subject MUST ALSO be on screen in the visible viewport.
    // For truncated file batches, the truncation notice MUST ALSO be on screen.
    if let Some(a) = ask_ref {
        let row_visible = |r: Option<i32>| {
            r.is_some_and(|ry| {
                ry >= s.scroll
                    && ry < s.scroll + vh
                    && (dy + ry - s.scroll) >= 2
                    && (dy + ry - s.scroll) < bottom
            })
        };
        let email_headers_ok = if is_email {
            row_visible(to_row) && row_visible(subject_row)
        } else {
            true
        };
        let files_truncated = a.kind == AskKind::Files
            && a.card.as_ref().is_some_and(|cd| {
                cd.preview
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            });
        let files_notice_ok = if files_truncated {
            row_visible(files_notice_row)
        } else {
            true
        };
        if title_drawn && btn_drawn && email_headers_ok && files_notice_ok && !editing_this {
            s.shown_card = Some(a.id.clone());
        } else if editing_this {
            s.shown_card = None;
        }
    }

    // Hints
    if has_acts {
        if one {
            if is_strict_email {
                chrome::hints(
                    c,
                    &[
                        ("esc", "back"),
                        ("/send", "let it leave"),
                        ("ctrl n", "keep the draft"),
                        ("ctrl k", "anything"),
                    ],
                );
            } else {
                chrome::hints(
                    c,
                    &[
                        ("esc", "back"),
                        ("ctrl y", "allow"),
                        ("ctrl n", "not now"),
                        ("ctrl k", "anything"),
                    ],
                );
            }
        } else if is_strict_email {
            chrome::hints(
                c,
                &[
                    ("↑↓", "move"),
                    ("← →", "section"),
                    ("/send", "let it leave"),
                    ("ctrl n", "keep the draft"),
                    ("ctrl k", "anything"),
                ],
            );
        } else {
            chrome::hints(
                c,
                &[
                    ("↑↓", "move"),
                    ("← →", "section"),
                    ("ctrl y", "allow"),
                    ("ctrl n", "not now"),
                    ("ctrl k", "anything"),
                ],
            );
        }
    } else if one {
        chrome::hints(c, &[("esc", "back"), ("ctrl k", "anything")]);
    } else {
        chrome::hints(
            c,
            &[("↑↓", "move"), ("← →", "section"), ("ctrl k", "anything")],
        );
    }
}

/// Left edge and width shared by the detail text, its card and the composer.
fn detail_box(w: i32, lw: i32) -> (i32, i32) {
    (lw + 4, (w - lw - 8).clamp(16, 100))
}

/// Hairline inside a card, joined to both of its borders.
fn card_rule(c: &mut Canvas<msg::Act>, x: i32, y: i32, w: i32) {
    pane::rule(c, x + 1, y, w - 2);
    pane::joint(c, x, y, "├");
    pane::joint(c, x + w - 1, y, "┤");
}

fn render_email_doc(
    page: &mut Canvas<msg::Act>,
    w: i32,
    src: &str,
) -> (i32, Option<i32>, Option<i32>) {
    let mut y = 0i32;
    let mut to_row = None;
    let mut subject_row = None;
    for line in src.split('\n') {
        if line.starts_with("= To|") && to_row.is_none() {
            to_row = Some(y);
        }
        if line.starts_with("= Subject|") && subject_row.is_none() {
            subject_row = Some(y);
        }
        y = text::doc(page, 0, y, w, line, f64::MAX);
    }
    (y, to_row, subject_row)
}

fn render_draft_editor(
    page: &mut Canvas<msg::Act>,
    w: i32,
    sess: &DraftEditSession,
    tones: super::super::tone::Tones,
) -> i32 {
    let mut y = 0i32;
    let max_w = w.max(1) as usize;
    let subj_active = sess.field == DraftEditField::Subject;
    page.put(
        0,
        y,
        &text::cut(
            if subj_active {
                "Editing subject (enter -> body, esc cancel)"
            } else {
                "Editing body (enter -> save & review, esc cancel)"
            },
            max_w,
        ),
        tones.accent,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
    y += 2;
    let subj_line = if subj_active {
        format!("Subject: {}│", text::plain(&sess.subject))
    } else {
        format!("Subject: {}", text::plain(&sess.subject))
    };
    y = text::doc(page, 0, y, w, &subj_line, f64::MAX);
    y += 1;
    let body_line = if !subj_active {
        format!("Body: {}│", text::plain(&sess.body))
    } else {
        format!("Body: {}", text::plain(&sess.body))
    };
    y = text::doc(page, 0, y, w, &body_line, f64::MAX);
    y
}

fn render_files_doc_interactive(
    page: &mut Canvas<msg::Act>,
    w: i32,
    ask: &Ask,
    s: &DeskState,
    tones: super::super::tone::Tones,
) -> (i32, Option<i32>) {
    let Some(ref card) = ask.card else {
        return (0, None);
    };
    let approval_id = &card.approval_id;
    let mut conflicts: Vec<(u32, String)> = Vec::new();
    let mut regular: Vec<(u32, String)> = Vec::new();
    if let Some(ops) = card.preview.get("ops").and_then(Value::as_array) {
        for (pos, op) in ops.iter().enumerate() {
            let op_idx = op
                .get("idx")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(pos as u32);
            let from_s = opt_str(op, "from").unwrap_or_default();
            let to_s = opt_str(op, "to").unwrap_or_default();
            let (_, from_name) = split_dir_file(&from_s);
            let (to_dir, _) = split_dir_file(&to_s);
            let conflict = op
                .get("conflict")
                .is_some_and(|c| !c.is_null() && c.as_str() != Some(""));
            let entry = if conflict {
                format!("{from_name} → {to_dir}  already exists")
            } else {
                format!("{from_name} → {to_dir}")
            };
            if conflict {
                conflicts.push((op_idx, entry));
            } else {
                regular.push((op_idx, entry));
            }
        }
    }
    let all_entries: Vec<(u32, String)> = conflicts.into_iter().chain(regular).collect();
    let cursor = s
        .inbox
        .op_cursor
        .as_ref()
        .filter(|(id, _)| id == approval_id)
        .map(|(_, idx)| *idx)
        .unwrap_or(0);
    let excluded_count = all_entries
        .iter()
        .filter(|(op_idx, _)| s.inbox.is_op_excluded(approval_id, *op_idx))
        .count();
    let shown = all_entries.len().min(FILES_LIMIT);
    let mut y = 0i32;
    let mut notice_row = None;

    if excluded_count > 0 {
        let included = all_entries.len().saturating_sub(excluded_count);
        let summary = format!("{excluded_count} excluded · {included} will apply  (x toggle, [ ] move)");
        page.put(0, y, &text::cut(&summary, w as usize), tones.warn, Ink::default());
        y += 1;
    }
    for (row_idx, (op_idx, entry)) in all_entries.into_iter().take(FILES_LIMIT).enumerate() {
        let excluded = s.inbox.is_op_excluded(approval_id, op_idx);
        let focused = row_idx == cursor;
        let mark = if excluded { "[ ]" } else { "[x]" };
        let lead = if focused { ">" } else { " " };
        let suffix = if excluded { "  skip" } else { "" };
        let line = format!("{lead}{mark} {}{suffix}", text::plain(&entry));
        let col = if excluded {
            tones.muted
        } else if entry.contains("already exists") {
            tones.warn
        } else {
            tones.text2
        };
        page.put(
            0,
            y,
            &text::cut(&line, w as usize),
            col,
            Ink {
                bold: focused,
                ..Ink::default()
            },
        );
        page.hit(
            0,
            y,
            w,
            1,
            msg::Act::Inbox(Act::ToggleOp {
                approval_id: approval_id.clone(),
                op_idx,
            }),
        );
        y += 1;
    }

    let truncated = card
        .preview
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if truncated {
        let total = card
            .preview
            .pointer("/counts/move")
            .and_then(Value::as_u64)
            .or_else(|| {
                card.preview
                    .get("ops")
                    .and_then(Value::as_array)
                    .map(|a| a.len() as u64)
            })
            .unwrap_or(0);
        let hidden = total.saturating_sub(shown as u64);
        y += 1;
        notice_row = Some(y);
        let msg = if hidden > 0 {
            format!("The list is longer than this. {total} files in total. {hidden} not shown.")
        } else {
            format!("The list is longer than this. {total} files in total.")
        };
        page.put(0, y, &text::cut(&msg, w as usize), tones.muted, Ink::default());
        y += 1;
    }
    (y, notice_row)
}

fn render_files_doc(
    page: &mut Canvas<msg::Act>,
    w: i32,
    src: &str,
    tones: super::super::tone::Tones,
) -> (i32, Option<i32>) {
    let mut y = 0i32;
    let mut notice_row = None;
    for line in src.split('\n') {
        if line.is_empty() {
            y += 1;
            continue;
        }
        if line.starts_with("The list is longer") && notice_row.is_none() {
            notice_row = Some(y);
        }
        let col = if line.contains("already exists") {
            tones.warn
        } else if line.starts_with("The list is longer") {
            tones.muted
        } else {
            tones.text2
        };
        page.put(0, y, &text::cut(line, w as usize), col, Ink::default());
        y += 1;
    }
    (y, notice_row)
}

fn render_diff_doc(
    page: &mut Canvas<msg::Act>,
    w: i32,
    src: &str,
    tones: super::super::tone::Tones,
) -> i32 {
    let mut y = 0i32;
    for line in src.split('\n') {
        let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
            (Some(tones.add_bg), tones.ok)
        } else if line.starts_with('-') && !line.starts_with("---") {
            (Some(tones.del_bg), tones.bad)
        } else if line.starts_with("@@") {
            (None, tones.info)
        } else {
            (None, tones.text2)
        };
        if let Some(bg_col) = bg {
            page.fill(0, y, w, 1, bg_col);
        }
        page.put(
            0,
            y,
            &text::cut(line, w as usize),
            fg,
            Ink {
                bg,
                ..Ink::default()
            },
        );
        y += 1;
    }
    y
}

fn draw_mail_split(c: &mut Canvas<msg::Act>, s: &mut DeskState, lw: i32, one: bool) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;

    let selected = s
        .inbox
        .mail_selected
        .as_deref()
        .and_then(|id| s.inbox.mail_messages.iter().find(|m| m.id == id))
        .or_else(|| s.inbox.mail_messages.first())
        .cloned();
    if let Some(ref sel) = selected {
        s.inbox.mail_selected = Some(sel.id.clone());
    }

    if lw > 0 {
        // Two folders under the tabs: Inbox and Sent, with active underline + hairline.
        let inbox_on = s.inbox.mail_folder == "inbox";
        let bar = if c.look.ascii { "=" } else { "━" };
        pane::rule(c, 0, 5, lw);
        let fx = c.put(
            3,
            4,
            "Inbox",
            if inbox_on { tones.text } else { tones.muted },
            Ink {
                bold: inbox_on,
                ..Ink::default()
            },
        );
        if inbox_on {
            c.put(3, 5, &bar.repeat(5), tones.accent, Ink::default());
        }
        c.hit(
            3,
            4,
            5,
            2,
            msg::Act::Inbox(Act::MailFolder("inbox".to_owned())),
        );
        c.put(
            fx + 3,
            4,
            "Sent",
            if !inbox_on { tones.text } else { tones.muted },
            Ink {
                bold: !inbox_on,
                ..Ink::default()
            },
        );
        if !inbox_on {
            c.put(fx + 3, 5, &bar.repeat(4), tones.accent, Ink::default());
        }
        c.hit(
            fx + 3,
            4,
            4,
            2,
            msg::Act::Inbox(Act::MailFolder("sent".to_owned())),
        );

        let list_top = 7i32;
        let list_bot = h - 3;
        if let Some(ref err) = s.inbox.mail_error {
            c.put(
                3,
                list_top,
                &text::cut(err, (lw - 6).max(1) as usize),
                tones.warn,
                Ink::default(),
            );
            c.put(
                3,
                list_top + 1,
                "Press ctrl r to try again.",
                tones.muted,
                Ink::default(),
            );
        } else if s.inbox.mail_messages.is_empty() {
            let label = if s.inbox.mail_loading {
                "Loading…"
            } else {
                "No mail yet."
            };
            c.put(3, list_top, label, tones.muted, Ink::default());
        } else {
            let view_h = (list_bot - list_top).max(1);
            let sel_idx = selected
                .as_ref()
                .and_then(|sel| s.inbox.mail_messages.iter().position(|m| m.id == sel.id))
                .unwrap_or(0);
            let sel_y = sel_idx as i32 * 3;
            if sel_y < s.inbox.mail_scroll {
                s.inbox.mail_scroll = sel_y;
            } else if sel_y + 2 > s.inbox.mail_scroll + view_h {
                s.inbox.mail_scroll = (sel_y + 2 - view_h).max(0);
            }
            let mut cy = list_top - s.inbox.mail_scroll;
            for msg in &s.inbox.mail_messages {
                let on = selected.as_ref().is_some_and(|sel| sel.id == msg.id);
                if cy >= list_top && cy + 2 <= list_bot {
                    if on {
                        kit::soft(c, 1, cy - 1, lw - 2, 4, tones.raised);
                    }
                    if msg.unread {
                        c.put(2, cy, "●", tones.accent_text, Ink::default());
                    }
                    let ago_s = format_ago(msg.sent_at.as_deref(), s.inbox.now_unix);
                    let ago_w = text::len(&ago_s) as i32;
                    let name_max = (lw - 8 - ago_w).max(1) as usize;
                    c.put(
                        4,
                        cy,
                        &text::cut(&msg.sender_name(), name_max),
                        if on { tones.text } else { tones.text2 },
                        Ink {
                            bold: on || msg.unread,
                            ..Ink::default()
                        },
                    );
                    if !ago_s.is_empty() {
                        c.put(lw - 3 - ago_w, cy, &ago_s, tones.muted, Ink::default());
                    }
                    c.put(
                        4,
                        cy + 1,
                        &text::cut(&msg.subject, (lw - 7).max(1) as usize),
                        tones.muted,
                        Ink {
                            bold: msg.unread,
                            ..Ink::default()
                        },
                    );
                    c.hit(
                        0,
                        cy - 1,
                        lw,
                        3,
                        msg::Act::Inbox(Act::SelectMail {
                            id: msg.id.clone(),
                            open_detail: one,
                        }),
                    );
                }
                cy += 3;
            }
        }
    }

    if lw >= w {
        chrome::hints(
            c,
            &[
                ("↑↓", "move"),
                ("f", "folder"),
                ("← →", "section"),
                ("enter", "open"),
                ("ctrl k", "anything"),
            ],
        );
        return;
    }

    let (x, dw) = detail_box(w, lw);
    let dy = pane::HEAD + if h >= 30 { 2 } else { 1 };
    if one {
        c.put(2, 2, "‹ Mail", tones.muted, Ink::default());
        c.hit(0, 1, 14, 2, msg::Act::Inbox(Act::Back));
    } else {
        pane::title(c, x, dw, "Message");
    }

    if let Some(ref msg) = selected {
        let mut lines = vec![format!("# {}", text::plain(&msg.subject)), String::new()];
        if !msg.from_address.is_empty() {
            lines.push(format!("= From|{}", text::plain(&msg.from_address)));
        }
        if !msg.to_addresses.is_empty() {
            lines.push(format!(
                "= To|{}",
                text::plain(&msg.to_addresses.join(", "))
            ));
        }
        if let Some(ref at) = msg.sent_at {
            lines.push(format!("= Sent|{}", format_ago(Some(at), s.inbox.now_unix)));
        }
        lines.push(String::new());
        let body = msg
            .body_text
            .as_deref()
            .filter(|b| !b.trim().is_empty())
            .unwrap_or(&msg.snippet);
        for bl in text::plain(body).split('\n') {
            lines.push(bl.to_owned());
        }
        if !msg.attachments.is_empty() {
            lines.push(String::new());
            for att in &msg.attachments {
                let sz = att.size.map(format_bytes).unwrap_or_default();
                if sz.is_empty() {
                    lines.push(format!("Attached: {}", text::plain(&att.name)));
                } else {
                    lines.push(format!("Attached: {}, {sz}", text::plain(&att.name)));
                }
            }
        }
        let doc = lines.join("\n");
        let page_h = (doc.lines().count() as i32 * 3 + 24).max(120);
        let mut page: Canvas<msg::Act> = Canvas::new(dw, page_h, tones.canvas, tones, s.look);
        let end = text::doc(&mut page, 0, 0, dw, &doc, f64::MAX);
        let last = h - 5;
        let vh = (last - dy + 1).max(0).min(end);
        let max_scroll = (end - vh).max(0);
        s.scroll = s.scroll.clamp(0, max_scroll);
        if vh > 0 {
            c.blit(&page, s.scroll, x, dy, vh);
        }
        if end > s.scroll + vh && vh > 0 {
            let badge = format!(" pgdn  {} more lines ", end - s.scroll - vh);
            c.put(
                (x + dw - text::len(&badge) as i32).max(x),
                dy + vh - 1,
                &badge,
                tones.text,
                Ink {
                    bg: Some(tones.hover),
                    ..Ink::default()
                },
            );
        }
        let by = dy + vh + 1;
        if by >= 2 && by < h - 2 {
            pane::rule(c, x, by - 1, dw);
            kit::button(
                c,
                x,
                by,
                "Reply",
                "r",
                msg::Act::Inbox(Act::ReplyMail),
                true,
            );
        }
    } else {
        pane::empty(
            c,
            x,
            dy,
            dw,
            h - 3 - dy,
            "No message open",
            "Pick one on the left to read it here.",
            &[],
        );
    }

    chrome::hints(
        c,
        &[
            ("↑↓", "move"),
            ("r", "reply"),
            ("f", "folder"),
            ("← →", "section"),
            ("ctrl k", "anything"),
        ],
    );
}

fn draw_contacts_split(c: &mut Canvas<msg::Act>, s: &mut DeskState, lw: i32, one: bool) {
    let w = c.w;
    let h = c.h;
    let tones = s.tones;
    let filtered: Vec<Contact> = filtered_contacts(s).into_iter().cloned().collect();
    let selected = s
        .inbox
        .contact_selected
        .as_deref()
        .and_then(|id| {
            filtered
                .iter()
                .find(|ct| ct.id.to_string() == id || ct.email == id)
        })
        .or_else(|| filtered.first())
        .cloned();
    if let Some(ref sel) = selected {
        s.inbox.contact_selected = Some(sel.id.to_string());
    }

    if lw > 0 {
        let mut list_top = 5i32;
        if s.inbox.contact_filtering || !s.inbox.contact_filter.is_empty() {
            let label = if s.inbox.contact_filter.is_empty() {
                "/ filter…".to_owned()
            } else {
                format!("/ {}", s.inbox.contact_filter)
            };
            c.fill(2, 4, lw - 4, 1, tones.raised);
            c.put(
                3,
                4,
                &text::cut(&label, (lw - 6).max(1) as usize),
                if s.inbox.contact_filter.is_empty() {
                    tones.muted
                } else {
                    tones.text
                },
                Ink::default(),
            );
            list_top = 6;
        }
        let list_bot = h - 3;
        if let Some(ref err) = s.inbox.contacts_error {
            c.put(
                3,
                list_top,
                &text::cut(err, (lw - 6).max(1) as usize),
                tones.warn,
                Ink::default(),
            );
            c.put(
                3,
                list_top + 1,
                "Press ctrl r to try again.",
                tones.muted,
                Ink::default(),
            );
        } else if filtered.is_empty() {
            let msg = if s.inbox.contacts_loading {
                "Loading…"
            } else if !s.inbox.contact_filter.is_empty() {
                "No matching contacts."
            } else {
                "No contacts yet."
            };
            c.put(3, list_top, msg, tones.muted, Ink::default());
        } else {
            let view_h = (list_bot - list_top).max(1);
            let sel_idx = selected
                .as_ref()
                .and_then(|sel| filtered.iter().position(|ct| ct.id == sel.id))
                .unwrap_or(0);
            let sel_y = sel_idx as i32 * 3;
            if sel_y < s.inbox.contact_scroll {
                s.inbox.contact_scroll = sel_y;
            } else if sel_y + 2 > s.inbox.contact_scroll + view_h {
                s.inbox.contact_scroll = (sel_y + 2 - view_h).max(0);
            }
            let mut cy = list_top - s.inbox.contact_scroll;
            for ct in &filtered {
                let on = selected.as_ref().is_some_and(|sel| sel.id == ct.id);
                if cy >= list_top && cy + 2 <= list_bot {
                    if on {
                        kit::soft(c, 1, cy - 1, lw - 2, 4, tones.raised);
                    }
                    let title = if ct.name.is_empty() {
                        &ct.email
                    } else {
                        &ct.name
                    };
                    c.put(
                        4,
                        cy,
                        &text::cut(title, (lw - 7).max(1) as usize),
                        if on { tones.text } else { tones.text2 },
                        Ink {
                            bold: on,
                            ..Ink::default()
                        },
                    );
                    c.put(
                        4,
                        cy + 1,
                        &text::cut(ct.subtitle(), (lw - 7).max(1) as usize),
                        tones.muted,
                        Ink::default(),
                    );
                    c.hit(
                        0,
                        cy - 1,
                        lw,
                        3,
                        msg::Act::Inbox(Act::SelectContact {
                            id: ct.id.to_string(),
                            open_detail: one,
                        }),
                    );
                }
                cy += 3;
            }
        }
    }

    if lw >= w {
        chrome::hints(
            c,
            &[
                ("↑↓", "move"),
                ("/", "filter"),
                ("← →", "section"),
                ("enter", "open"),
                ("ctrl k", "anything"),
            ],
        );
        return;
    }

    let (x, dw) = detail_box(w, lw);
    let dy = pane::HEAD + if h >= 30 { 2 } else { 1 };
    if one {
        c.put(2, 2, "‹ Contacts", tones.muted, Ink::default());
        c.hit(0, 1, 14, 2, msg::Act::Inbox(Act::Back));
    } else {
        pane::title(c, x, dw, "Contact");
    }

    if let Some(ref ct) = selected {
        let heading = if ct.name.is_empty() {
            &ct.email
        } else {
            &ct.name
        };
        let mut lines = vec![format!("# {}", text::plain(heading)), String::new()];
        if !ct.email.is_empty() {
            lines.push(format!("= Email|{}", text::plain(&ct.email)));
        }
        if !ct.organization.is_empty() {
            lines.push(format!("= Organisation|{}", text::plain(&ct.organization)));
        }
        if !ct.role.is_empty() {
            lines.push(format!("= Role|{}", text::plain(&ct.role)));
        }
        if !ct.aliases.is_empty() {
            lines.push(format!("= Aliases|{}", text::plain(&ct.aliases)));
        }
        if !ct.source.is_empty() {
            lines.push(format!("= Source|{}", text::plain(&ct.source)));
        }
        let doc = lines.join("\n");
        let page_h = 60;
        let mut page: Canvas<msg::Act> = Canvas::new(dw, page_h, tones.canvas, tones, s.look);
        let end = text::doc(&mut page, 0, 0, dw, &doc, f64::MAX);
        let last = h - 3;
        let vh = (last - dy + 1).max(0).min(end);
        if vh > 0 {
            c.blit(&page, 0, x, dy, vh);
        }
    } else {
        pane::empty(
            c,
            x,
            dy,
            dw,
            h - 3 - dy,
            "No contact open",
            "Pick one on the left to see the details here.",
            &[],
        );
    }

    chrome::hints(
        c,
        &[
            ("↑↓", "move"),
            ("/", "filter"),
            ("← →", "section"),
            ("ctrl k", "anything"),
        ],
    );
}

pub fn enter(s: &mut DeskState) -> Vec<msg::Fx> {
    s.inbox.now_unix = rows::now_unix_secs();
    let tab = s.tab[Room::Inbox.idx()].min(2);
    let mut fx = Vec::new();
    match tab {
        1 if !s.inbox.mail_loading => {
            s.inbox.mail_loading = true;
            s.inbox.mail_error = None;
            fx.push(msg::Fx::Inbox(Fx::LoadMail {
                folder: s.inbox.mail_folder.clone(),
            }));
        }
        2 if !s.inbox.contacts_loading => {
            s.inbox.contacts_loading = true;
            s.inbox.contacts_error = None;
            fx.push(msg::Fx::Inbox(Fx::LoadContacts));
        }
        _ => {}
    }
    fx
}

pub fn poll(s: &mut DeskState) -> Vec<msg::Fx> {
    s.inbox.now_unix = rows::now_unix_secs();
    let tab = s.tab[Room::Inbox.idx()].min(2);
    let mut fx = Vec::new();
    if tab == 1 && !s.inbox.mail_loaded && !s.inbox.mail_loading {
        s.inbox.mail_loading = true;
        fx.push(msg::Fx::Inbox(Fx::LoadMail {
            folder: s.inbox.mail_folder.clone(),
        }));
    } else if tab == 2 && !s.inbox.contacts_loaded && !s.inbox.contacts_loading {
        s.inbox.contacts_loading = true;
        fx.push(msg::Fx::Inbox(Fx::LoadContacts));
    }
    fx
}

pub fn key(s: &mut DeskState, k: &Key) -> Option<Vec<msg::Fx>> {
    let tab = s.tab[Room::Inbox.idx()].min(2);
    let one = s.size.0 < 84;

    // Inline email draft editor (C6-08): consume all keys cleanly while active.
    if tab == 0 && s.inbox.editing_draft.is_some() {
        let mut commit: Option<DraftEditSession> = None;
        let mut cancel = false;
        if let Some(ref mut sess) = s.inbox.editing_draft {
            match k {
                Key::Esc => {
                    cancel = true;
                }
                Key::Enter => {
                    if sess.field == DraftEditField::Subject {
                        sess.field = DraftEditField::Body;
                    } else {
                        commit = Some(sess.clone());
                    }
                }
                Key::Backspace => match sess.field {
                    DraftEditField::Subject => {
                        sess.subject.pop();
                    }
                    DraftEditField::Body => {
                        sess.body.pop();
                    }
                },
                Key::DeleteWord | Key::Ctrl('u') => match sess.field {
                    DraftEditField::Subject => sess.subject.clear(),
                    DraftEditField::Body => sess.body.clear(),
                },
                Key::Char(ch) if *ch >= ' ' => match sess.field {
                    DraftEditField::Subject => sess.subject.push(*ch),
                    DraftEditField::Body => sess.body.push(*ch),
                },
                _ => {}
            }
        }
        if cancel {
            s.inbox.editing_draft = None;
            s.say("Edit canceled. Original draft unchanged.", Tone::Info);
        } else if let Some(done) = commit {
            s.inbox.editing_draft = None;
            let edit = DraftEdit {
                subject: Some(done.subject),
                body: Some(done.body),
            };
            s.inbox
                .draft_edits
                .insert(done.approval_id.clone(), (done.bound_sha.clone(), edit));
            s.inbox
                .read_to_end
                .remove(&(done.approval_id.clone(), done.bound_sha.clone()));
            s.inbox.warned_send = None;
            s.shown_card = None;
            s.say("Draft updated locally. Read it, then type /send.", Tone::Info);
        }
        return Some(Vec::new());
    }

    // Contacts `/` filter editing when active.
    if tab == 2 && s.inbox.contact_filtering {
        match k {
            Key::Esc => {
                s.inbox.contact_filtering = false;
                s.inbox.contact_filter.clear();
                s.inbox.contact_scroll = 0;
                return Some(Vec::new());
            }
            Key::Enter => {
                s.inbox.contact_filtering = false;
                return Some(Vec::new());
            }
            Key::Backspace => {
                s.inbox.contact_filter.pop();
                s.inbox.contact_scroll = 0;
                return Some(Vec::new());
            }
            Key::DeleteWord | Key::Ctrl('u') => {
                s.inbox.contact_filter.clear();
                s.inbox.contact_scroll = 0;
                return Some(Vec::new());
            }
            Key::Up | Key::Down => {
                let d = if *k == Key::Up { -1 } else { 1 };
                move_contact_sel(s, d);
                return Some(Vec::new());
            }
            Key::Char(ch) if *ch >= ' ' => {
                s.inbox.contact_filter.push(*ch);
                s.inbox.contact_scroll = 0;
                return Some(Vec::new());
            }
            _ => return Some(Vec::new()),
        }
    }

    // Queue tab unread-long-email interception (ctrl y / ctrl n are handled by input.rs).
    if tab == 0 {
        match k {
            Key::Enter if s.text.trim() == "/send" => {
                if !s.pasted
                    && !s.completed
                    && s.data.conn == Conn::Connected
                    && dive::ask(s).is_none()
                {
                    if let Some(id) = ask(s) {
                        if s.shown_card.as_deref() == Some(id.as_str()) {
                            let first_seen = s.first_seen.get(&id).copied().unwrap_or(s.now);
                            if s.now - first_seen >= CARD_SETTLE_SECS {
                                if let Some(a) = s.data.ask_by_id(&id) {
                                    if a.kind == AskKind::Email {
                                        if let Some(cd) = a.card.as_ref() {
                                            if cd.policy_violations.is_empty() {
                                                let drawn_sha = s
                                                    .data
                                                    .drawn_draft_sha
                                                    .get(&cd.approval_id)
                                                    .cloned()
                                                    .flatten();
                                                if let Some(ref sha) = cd.draft_sha256 {
                                                    if drawn_sha.as_deref() == Some(sha.as_str())
                                                        && s.inbox.unread_lines > 0
                                                        && !s
                                                            .inbox
                                                            .read_to_end
                                                            .contains(&(id.clone(), sha.clone()))
                                                        && s.inbox.warned_send.as_ref()
                                                            != Some(&(id.clone(), sha.clone()))
                                                    {
                                                        let n = s.inbox.unread_lines;
                                                        let sha_owned = sha.clone();
                                                        s.clear_text();
                                                        s.inbox.warned_send = Some((id, sha_owned));
                                                        s.say(
                                                            format!("There are {n} more lines. Read them, or type /send again."),
                                                            Tone::Warn,
                                                        );
                                                        return Some(Vec::new());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                return None;
            }
            _ => {}
        }
    }

    // Navigation & shortcuts only when the composer is empty.
    if !s.text.is_empty() {
        return None;
    }

    match k {
        Key::Up | Key::Down => {
            let d = if *k == Key::Up { -1 } else { 1 };
            match tab {
                0 => {
                    let flat = flat_queue(s);
                    if !flat.is_empty() {
                        let cur = s
                            .inbox
                            .selected_id
                            .as_deref()
                            .and_then(|id| flat.iter().position(|it| it.id() == id))
                            .unwrap_or(0) as isize;
                        let next = (cur + d).clamp(0, flat.len() as isize - 1) as usize;
                        pick_queue_index(s, &flat, next);
                    }
                    Some(Vec::new())
                }
                1 => {
                    let fx = move_mail_sel(s, d);
                    Some(fx)
                }
                _ => {
                    move_contact_sel(s, d);
                    Some(Vec::new())
                }
            }
        }
        Key::PgUp => {
            s.scroll = (s.scroll - 12).max(0);
            Some(Vec::new())
        }
        Key::PgDn => {
            s.scroll = s.scroll.saturating_add(12);
            Some(Vec::new())
        }
        Key::Enter if one && !s.open => {
            s.open = true;
            if tab == 1 {
                if let Some(id) = s.inbox.mail_selected.clone() {
                    let unread = s
                        .inbox
                        .mail_messages
                        .iter()
                        .find(|m| m.id == id)
                        .is_some_and(|m| m.unread);
                    return Some(vec![msg::Fx::Inbox(Fx::LoadMailDetail {
                        id,
                        mark_read: unread,
                    })]);
                }
            }
            Some(Vec::new())
        }
        Key::Char('f') if tab == 1 => {
            let next_folder = if s.inbox.mail_folder == "inbox" {
                "sent"
            } else {
                "inbox"
            };
            Some(switch_mail_folder(s, next_folder.to_owned()))
        }
        Key::Char('r') if tab == 1 => Some(reply_to_selected_mail(s)),
        Key::Char('e') if tab == 0 => {
            start_draft_edit(s);
            Some(Vec::new())
        }
        Key::Char('x') if tab == 0 => {
            toggle_focused_op(s);
            Some(Vec::new())
        }
        Key::Char('[') | Key::Char(']') if tab == 0 => {
            let delta = if *k == Key::Char('[') { -1 } else { 1 };
            move_op_cursor(s, delta);
            Some(Vec::new())
        }
        Key::Char('/') if tab == 2 => {
            s.inbox.contact_filtering = true;
            Some(Vec::new())
        }
        _ => None,
    }
}

fn switch_mail_folder(s: &mut DeskState, folder: String) -> Vec<msg::Fx> {
    if folder != "inbox" && folder != "sent" {
        return Vec::new();
    }
    s.inbox.mail_folder = folder.clone();
    s.inbox.mail_selected = None;
    s.inbox.mail_scroll = 0;
    s.inbox.mail_loading = true;
    s.inbox.mail_error = None;
    s.scroll = 0;
    vec![msg::Fx::Inbox(Fx::LoadMail { folder })]
}

fn move_mail_sel(s: &mut DeskState, d: isize) -> Vec<msg::Fx> {
    if s.inbox.mail_messages.is_empty() {
        return Vec::new();
    }
    let cur = s
        .inbox
        .mail_selected
        .as_deref()
        .and_then(|id| s.inbox.mail_messages.iter().position(|m| m.id == id))
        .unwrap_or(0) as isize;
    let next = (cur + d).clamp(0, s.inbox.mail_messages.len() as isize - 1) as usize;
    let msg = &s.inbox.mail_messages[next];
    let id = msg.id.clone();
    let unread = msg.unread;
    let changed = s.inbox.mail_selected.as_deref() != Some(id.as_str());
    s.inbox.mail_selected = Some(id.clone());
    if changed {
        s.scroll = 0;
        return vec![msg::Fx::Inbox(Fx::LoadMailDetail {
            id,
            mark_read: unread,
        })];
    }
    Vec::new()
}

fn move_contact_sel(s: &mut DeskState, d: isize) {
    let filtered = filtered_contacts(s);
    if filtered.is_empty() {
        return;
    }
    let cur = s
        .inbox
        .contact_selected
        .as_deref()
        .and_then(|id| filtered.iter().position(|c| c.id.to_string() == id))
        .unwrap_or(0) as isize;
    let next = (cur + d).clamp(0, filtered.len() as isize - 1) as usize;
    s.inbox.contact_selected = Some(filtered[next].id.to_string());
}

fn reply_to_selected_mail(s: &mut DeskState) -> Vec<msg::Fx> {
    let Some(msg) = s
        .inbox
        .mail_selected
        .as_deref()
        .and_then(|id| s.inbox.mail_messages.iter().find(|m| m.id == id))
        .cloned()
    else {
        return Vec::new();
    };
    let who = if s.data.crew.iter().any(|m| m.id == "doc-writer") {
        "doc-writer"
    } else {
        "lead"
    };
    let draft = format!(
        "Draft a reply to “{}” from {}: ",
        msg.subject, msg.from_address
    );
    let fx = s.go(Room::Team, None, Some(who));
    s.set_text(draft);
    fx
}

pub fn act(s: &mut DeskState, a: Act) -> Vec<msg::Fx> {
    match a {
        Act::SelectQueue { id, open_detail } => {
            let flat = flat_queue(s);
            if let Some(idx) = flat.iter().position(|it| it.id() == id) {
                pick_queue_index(s, &flat, idx);
            }
            if open_detail {
                s.open = true;
            }
            Vec::new()
        }
        Act::MailFolder(folder) => switch_mail_folder(s, folder),
        Act::SelectMail { id, open_detail } => {
            let unread = s
                .inbox
                .mail_messages
                .iter()
                .find(|m| m.id == id)
                .is_some_and(|m| m.unread);
            s.inbox.mail_selected = Some(id.clone());
            s.scroll = 0;
            if open_detail {
                s.open = true;
            }
            vec![msg::Fx::Inbox(Fx::LoadMailDetail {
                id,
                mark_read: unread,
            })]
        }
        Act::SelectContact { id, open_detail } => {
            s.inbox.contact_selected = Some(id);
            if open_detail {
                s.open = true;
            }
            Vec::new()
        }
        Act::ReplyMail => reply_to_selected_mail(s),
        Act::ToggleOp {
            approval_id,
            op_idx,
        } => {
            s.inbox.toggle_op(&approval_id, op_idx);
            Vec::new()
        }
        Act::EditDraft => {
            start_draft_edit(s);
            Vec::new()
        }
        Act::Back => {
            s.open = false;
            Vec::new()
        }
    }
}

fn start_draft_edit(s: &mut DeskState) {
    let Some(id) = ask(s) else {
        return;
    };
    let Some(a) = s.data.ask_by_id(&id).cloned() else {
        return;
    };
    if a.kind != AskKind::Email {
        return;
    }
    let Some(cd) = a.card else {
        return;
    };
    if !cd.policy_violations.is_empty() {
        s.say("Blocked by policy. Cannot edit draft.", Tone::Warn);
        return;
    }
    let Some(bound_sha) = cd.draft_sha256.clone() else {
        s.say("Draft has no hash yet. Wait for refresh.", Tone::Warn);
        return;
    };
    let prev = s
        .inbox
        .draft_edits
        .get(&cd.approval_id)
        .filter(|(sha, _)| sha == &bound_sha)
        .map(|(_, e)| e.clone());
    let subject = prev
        .as_ref()
        .and_then(|e| e.subject.clone())
        .or_else(|| cd.subject.clone())
        .unwrap_or_default();
    let body = prev
        .as_ref()
        .and_then(|e| e.body.clone())
        .or_else(|| {
            cd.preview
                .get("body")
                .and_then(Value::as_str)
                .map(sanitize_multiline_text)
        })
        .or_else(|| cd.body_preview.clone())
        .unwrap_or_default();
    s.inbox.editing_draft = Some(DraftEditSession {
        approval_id: cd.approval_id,
        bound_sha,
        field: DraftEditField::Subject,
        subject,
        body,
    });
    s.shown_card = None;
}

fn move_op_cursor(s: &mut DeskState, delta: isize) {
    let Some(id) = ask(s) else {
        return;
    };
    let Some(a) = s.data.ask_by_id(&id).cloned() else {
        return;
    };
    let indices = file_op_indices(&a);
    if indices.is_empty() {
        return;
    }
    let aid = a
        .card
        .as_ref()
        .map(|c| c.approval_id.clone())
        .unwrap_or(id);
    let cur = s
        .inbox
        .op_cursor
        .as_ref()
        .filter(|(cid, _)| cid == &aid)
        .map(|(_, i)| *i)
        .unwrap_or(0) as isize;
    let next = (cur + delta).clamp(0, indices.len() as isize - 1) as usize;
    s.inbox.op_cursor = Some((aid, next));
}

fn toggle_focused_op(s: &mut DeskState) {
    let Some(id) = ask(s) else {
        return;
    };
    let Some(a) = s.data.ask_by_id(&id).cloned() else {
        return;
    };
    if a.kind != AskKind::Files {
        return;
    }
    let indices = file_op_indices(&a);
    if indices.is_empty() {
        return;
    }
    let aid = a
        .card
        .as_ref()
        .map(|c| c.approval_id.clone())
        .unwrap_or(id);
    let cur = s
        .inbox
        .op_cursor
        .as_ref()
        .filter(|(cid, _)| cid == &aid)
        .map(|(_, i)| *i)
        .unwrap_or(0)
        .min(indices.len() - 1);
    s.inbox.toggle_op(&aid, indices[cur]);
    s.inbox.op_cursor = Some((aid, cur));
}

pub fn wheel(s: &mut DeskState, d: i32) -> Vec<msg::Fx> {
    s.scroll = (s.scroll + d * 3).max(0);
    Vec::new()
}

pub fn submit(s: &mut DeskState, text: String) -> Vec<msg::Fx> {
    if s.data.conn != Conn::Connected {
        s.say(
            "Not connected. Decisions wait until the daemon answers.",
            Tone::Warn,
        );
        return Vec::new();
    }
    let flat = flat_queue(s);
    let sel = picked(s, &flat).cloned();
    let Some(item) = sel else {
        return vec![msg::Fx::Inbox(Fx::SendMessage {
            thread_id: None,
            bot_id: "lead".to_owned(),
            text,
        })];
    };

    match item {
        QueueItem::Ask(ask) => {
            if let Some(card) = ask.card {
                let trimmed = text.trim();
                if trimmed.starts_with('/') {
                    let word = trimmed.split_whitespace().next().unwrap_or(trimmed);
                    if !word.strip_prefix('/').is_some_and(|w| w.contains('/')) {
                        s.say(
                            format!("Unknown command {word} — card left unchanged."),
                            Tone::Warn,
                        );
                        return Vec::new();
                    }
                }
                vec![msg::Fx::Inbox(Fx::ReviseApproval {
                    approval_id: card.approval_id,
                    thread_id: ask.thread_id,
                    bot_id: ask.who,
                    text,
                })]
            } else {
                let item_id = ask.item_id.unwrap_or(ask.id);
                vec![msg::Fx::Inbox(Fx::AnswerMessage { item_id, text })]
            }
        }
        QueueItem::Working(run) => vec![msg::Fx::Inbox(Fx::SendMessage {
            thread_id: run.thread_id,
            bot_id: "lead".to_owned(),
            text,
        })],
        QueueItem::Finished { who, thread_id, .. } => vec![msg::Fx::Inbox(Fx::SendMessage {
            thread_id,
            bot_id: who,
            text,
        })],
    }
}

pub fn apply(s: &mut DeskState, m: Msg) -> Vec<msg::Fx> {
    s.inbox.now_unix = rows::now_unix_secs();
    match m {
        Msg::MailLoaded { folder, messages } => {
            if folder != s.inbox.mail_folder {
                return Vec::new();
            }
            s.inbox.mail_loading = false;
            s.inbox.mail_loaded = true;
            s.inbox.mail_error = None;
            let prev = s.inbox.mail_selected.clone();
            s.inbox.mail_messages = messages;
            if let Some(prev_id) = prev {
                if s.inbox.mail_messages.iter().any(|m| m.id == prev_id) {
                    s.inbox.mail_selected = Some(prev_id);
                    return Vec::new();
                }
            }
            s.inbox.mail_selected = s.inbox.mail_messages.first().map(|m| m.id.clone());
            if let Some(first) = s.inbox.mail_messages.first() {
                return vec![msg::Fx::Inbox(Fx::LoadMailDetail {
                    id: first.id.clone(),
                    mark_read: false,
                })];
            }
            Vec::new()
        }
        Msg::MailError { folder, error } => {
            if folder != s.inbox.mail_folder {
                return Vec::new();
            }
            s.inbox.mail_loading = false;
            s.inbox.mail_loaded = true;
            s.inbox.mail_error = Some(error);
            Vec::new()
        }
        Msg::MailDetailLoaded {
            id,
            detail,
            marked_read,
        } => {
            if let Some(m) = s.inbox.mail_messages.iter_mut().find(|m| m.id == id) {
                m.apply_detail_json(&detail);
                if marked_read {
                    m.unread = false;
                }
            }
            Vec::new()
        }
        Msg::ContactsLoaded(contacts) => {
            s.inbox.contacts_loading = false;
            s.inbox.contacts_loaded = true;
            s.inbox.contacts_error = None;
            s.inbox.contacts = contacts;
            if s.inbox.contact_selected.is_none() {
                s.inbox.contact_selected = s.inbox.contacts.first().map(|c| c.id.to_string());
            }
            Vec::new()
        }
        Msg::ContactsError(error) => {
            s.inbox.contacts_loading = false;
            s.inbox.contacts_loaded = true;
            s.inbox.contacts_error = Some(error);
            Vec::new()
        }
        Msg::ActionFinished {
            toast,
            tone,
            refresh,
        } => {
            s.say(toast, tone);
            if refresh {
                vec![msg::Fx::Core(CoreFx::Refresh)]
            } else {
                Vec::new()
            }
        }
    }
}

pub fn ask(s: &DeskState) -> Option<String> {
    if s.tab[Room::Inbox.idx()] != 0 {
        return None;
    }
    if let Some(ref sel_id) = s.inbox.selected_id {
        if s.data.ask_by_id(sel_id).is_some() {
            return Some(sel_id.clone());
        }
    }
    s.data.asks.last().map(|a| a.id.clone())
}

pub fn reveal(s: &mut DeskState, id: &str) {
    s.tab[Room::Inbox.idx()] = 0;
    s.inbox.selected_id = Some(id.to_owned());
    s.scroll = 0;
    if s.size.0 < 84 {
        s.open = true;
    }
}

pub fn can_type(s: &DeskState) -> bool {
    let narrow = s.size.0 < 84;
    s.tab[Room::Inbox.idx()] == 0 && (!narrow || s.open)
}

pub fn place(s: &DeskState) -> String {
    let tab = Room::Inbox
        .tabs()
        .get(s.tab[Room::Inbox.idx()])
        .copied()
        .unwrap_or("Queue");
    format!("inbox {tab}")
}

pub async fn run(fx: Fx, ctx: Ctx) {
    let Ok(_permit) = ctx.gate.clone().acquire_owned().await else {
        return;
    };
    match fx {
        Fx::LoadMail { folder } => match ctx
            .client
            .list_mail_messages(Some(&folder), None, 100)
            .await
        {
            Ok(val) => {
                let messages: Vec<MailMessage> = val
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(MailMessage::from_summary_json)
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = ctx
                    .tx
                    .send(msg::Msg::Inbox(Msg::MailLoaded { folder, messages }));
            }
            Err(err) => {
                let _ = ctx.tx.send(msg::Msg::Inbox(Msg::MailError {
                    folder,
                    error: clean_one(&err.message),
                }));
            }
        },
        Fx::LoadMailDetail { id, mark_read } => match ctx.client.get_mail_message(&id).await {
            Ok(detail) => {
                let mut marked_read = false;
                if mark_read && ctx.client.mark_mail_read(&id).await.is_ok() {
                    marked_read = true;
                }
                let _ = ctx.tx.send(msg::Msg::Inbox(Msg::MailDetailLoaded {
                    id,
                    detail,
                    marked_read,
                }));
            }
            Err(err) => {
                let _ = ctx.tx.send(msg::Msg::Toast(
                    Tone::Warn,
                    format!("Could not open that message: {}", clean_one(&err.message)),
                ));
            }
        },
        Fx::LoadContacts => match ctx.client.list_contacts(None).await {
            Ok(arr) => {
                let contacts: Vec<Contact> = arr.iter().filter_map(Contact::from_json).collect();
                let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ContactsLoaded(contacts)));
            }
            Err(err) => {
                let _ = ctx
                    .tx
                    .send(msg::Msg::Inbox(Msg::ContactsError(clean_one(&err.message))));
            }
        },
        Fx::ReviseApproval {
            approval_id,
            thread_id,
            bot_id,
            text,
        } => {
            // Steer cannot answer an approval; first deny, then start the message in the same thread.
            let deny_req = ApprovalDecisionRequest {
                allow: false,
                edits: None,
                exclude_ops: Vec::new(),
            };
            if let Err(err) = ctx.client.decide_approval(&approval_id, &deny_req).await {
                let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                    toast: format!("Could not update the draft: {}", clean_one(&err.message)),
                    tone: Tone::Warn,
                    refresh: true,
                }));
                return;
            }
            let name = if bot_id == "lead" {
                "Ring".to_owned()
            } else {
                bot_id.clone()
            };
            let start_req = RingStartRunRequest {
                prompt: text,
                attachments: Vec::new(),
                mode: RunMode::default(),
                auto_approve: AutoApprove::default(),
                client: "tui".to_owned(),
                thread_id,
                model_id: None,
                enable_thinking: false,
                bot_id: Some(bot_id),
            };
            match ctx.client.ring_start_run(&start_req).await {
                Ok(_) => {
                    let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                        toast: format!("{name} keeps the draft and works on your change."),
                        tone: Tone::Ok,
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                        toast: format!(
                            "Draft kept, could not start change: {}",
                            clean_one(&err.message)
                        ),
                        tone: Tone::Warn,
                        refresh: true,
                    }));
                }
            }
        }
        Fx::AnswerMessage { item_id, text } => {
            let req = InboxResolveRequest {
                action: "answer".to_owned(),
                answer: Some(text),
                edits: None,
            };
            match ctx.client.resolve_inbox_item(&item_id, &req).await {
                Ok(_) => {
                    let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                        toast: "Sent your answer.".to_owned(),
                        tone: Tone::Ok,
                        refresh: true,
                    }));
                }
                Err(err) => {
                    let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                        toast: format!("Could not send answer: {}", clean_one(&err.message)),
                        tone: Tone::Warn,
                        refresh: true,
                    }));
                }
            }
        }
        Fx::SendMessage {
            thread_id,
            bot_id,
            text,
        } => {
            let start_req = RingStartRunRequest {
                prompt: text,
                attachments: Vec::new(),
                mode: RunMode::default(),
                auto_approve: AutoApprove::default(),
                client: "tui".to_owned(),
                thread_id,
                model_id: None,
                enable_thinking: false,
                bot_id: Some(bot_id),
            };
            if let Err(err) = ctx.client.ring_start_run(&start_req).await {
                let _ = ctx.tx.send(msg::Msg::Inbox(Msg::ActionFinished {
                    toast: format!("Could not send message: {}", clean_one(&err.message)),
                    tone: Tone::Warn,
                    refresh: false,
                }));
            }
        }
    }
}
