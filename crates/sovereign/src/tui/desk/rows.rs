//! Lenient daemon JSON -> sanitized plain structs for the MAOS desk TUI.
//!
//! Every daemon/file/model string passes through `sanitize_terminal_text` or
//! `sanitize_multiline_text` here before entering `DeskState`.

use super::face::{self, Looks};
use crate::bots::BotPublic;
use crate::cli_output::sanitize_terminal_text;
use crate::daemon_client::core::ModelsInfo;
use crate::tui::shell::approval_card::BoundApprovalCard;
use serde_json::Value;
use sovereign_types::ApprovalRequest;
use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn clean_one(raw: &str) -> String {
    sanitize_terminal_text(raw).trim().to_owned()
}

fn s_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .map(clean_one)
        .unwrap_or_default()
}

fn opt_s_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(clean_one)
        .filter(|s| !s.is_empty())
}

fn bool_field(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn usize_field(v: &Value, key: &str) -> usize {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

fn u64_opt_field(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn str_vec_field(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(clean_one)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mate {
    pub id: String,
    pub name: String,
    pub role: String,
    pub role_template: String,
    pub ring_tools: Vec<String>,
    pub looks: Looks,
}

impl Mate {
    pub fn from_bot_public(bot: &BotPublic) -> Self {
        let id = clean_one(&bot.id);
        let name = if id == "lead" {
            "Ring".to_owned()
        } else {
            let n = clean_one(&bot.name);
            if n.is_empty() {
                id.clone()
            } else {
                n
            }
        };
        Self {
            looks: face::looks_for(&id),
            id,
            name,
            role: clean_one(&bot.description),
            role_template: clean_one(&bot.role_template),
            ring_tools: bot.ring_tools.iter().map(|t| clean_one(t)).collect(),
        }
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let id = s_field(v, "id");
        if id.is_empty() {
            return None;
        }
        let name = if id == "lead" {
            "Ring".to_owned()
        } else {
            let n = s_field(v, "name");
            if n.is_empty() {
                id.clone()
            } else {
                n
            }
        };
        Some(Self {
            looks: face::looks_for(&id),
            id,
            name,
            role: s_field(v, "description"),
            role_template: s_field(v, "role_template"),
            ring_tools: str_vec_field(v, "ring_tools"),
        })
    }

    pub fn dive_mate() -> Self {
        Self {
            id: "dive".to_owned(),
            name: "Dive".to_owned(),
            role: "Uses this computer for you.".to_owned(),
            role_template: "dive".to_owned(),
            ring_tools: Vec::new(),
            looks: face::looks_for("dive"),
        }
    }
}

/// Build the ordered crew list: `lead` ("Ring") first, then API order, then
/// `dive` last when `local && dive_enabled`.
pub fn build_crew(bots: &[Mate], local: bool, dive_enabled: bool) -> Vec<Mate> {
    let mut crew = Vec::with_capacity(bots.len() + 1);
    if let Some(lead) = bots.iter().find(|m| m.id == "lead") {
        let mut ring = lead.clone();
        ring.name = "Ring".to_owned();
        crew.push(ring);
    }
    for bot in bots {
        if bot.id == "lead" || bot.id == "dive" {
            continue;
        }
        crew.push(bot.clone());
    }
    if local && dive_enabled {
        crew.push(Mate::dive_mate());
    }
    crew
}

pub fn default_crew() -> Vec<Mate> {
    vec![Mate {
        id: "lead".to_owned(),
        name: "Ring".to_owned(),
        role: "Coordinates the team.".to_owned(),
        role_template: "lead".to_owned(),
        ring_tools: Vec::new(),
        looks: face::looks_for("lead"),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub run_id: String,
    pub thread_id: Option<String>,
    pub prompt: String,
    pub status: String,
    pub stage: Option<String>,
    pub created_at: Option<String>,
    pub finished_at: Option<String>,
    pub summary: String,
    pub undoable: usize,
}

impl RunRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let undoable = v
            .get("undoable")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        Some(Self {
            run_id: s_field(v, "run_id"),
            thread_id: opt_s_field(v, "thread_id"),
            prompt: s_field(v, "prompt"),
            status: s_field(v, "status"),
            stage: opt_s_field(v, "stage"),
            created_at: opt_s_field(v, "created_at"),
            finished_at: opt_s_field(v, "finished_at"),
            summary: s_field(v, "summary"),
            undoable,
        })
    }

    pub fn is_live(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "queued" | "pending" | "waiting_approval" | "planning"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    pub thread_id: String,
    pub title: String,
    pub active_run_id: Option<String>,
    pub waiting_approval: bool,
    pub run_count: usize,
    pub updated_at: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    pub who: String,
}

impl ThreadRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        if bool_field(v, "archived") {
            return None;
        }
        let title = s_field(v, "title");
        let who = opt_s_field(v, "who").unwrap_or_default();
        Some(Self {
            thread_id: s_field(v, "thread_id"),
            title,
            active_run_id: opt_s_field(v, "active_run_id"),
            waiting_approval: bool_field(v, "waiting_approval"),
            run_count: usize_field(v, "run_count"),
            updated_at: opt_s_field(v, "updated_at"),
            pinned: bool_field(v, "pinned"),
            archived: false,
            who,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub item_id: String,
    pub tab: String,
    pub source: String,
    pub thread_id: Option<String>,
    pub run_id: Option<String>,
    pub routine_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub created_at: Option<String>,
    pub resolved_at: Option<String>,
    pub approval_id: Option<String>,
}

impl InboxRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let item_id = opt_s_field(v, "item_id").or_else(|| opt_s_field(v, "id"))?;
        let approval_id = v
            .pointer("/ref_json/approval_id")
            .and_then(Value::as_str)
            .map(clean_one)
            .filter(|s| !s.is_empty());
        Some(Self {
            item_id,
            tab: s_field(v, "tab"),
            source: s_field(v, "source"),
            thread_id: opt_s_field(v, "thread_id"),
            run_id: opt_s_field(v, "run_id"),
            routine_id: opt_s_field(v, "routine_id"),
            title: s_field(v, "title"),
            summary: s_field(v, "summary"),
            created_at: opt_s_field(v, "created_at"),
            resolved_at: opt_s_field(v, "resolved_at"),
            approval_id,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineRow {
    pub id: String,
    pub bot_id: String,
    pub title_sentence: String,
    pub schedule: String,
    pub enabled: bool,
    pub fail_count: usize,
    pub thread_id: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub next_run_at: Option<String>,
    pub running_since: Option<String>,
}

impl RoutineRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        Some(Self {
            id: s_field(v, "id"),
            bot_id: opt_s_field(v, "bot_id").unwrap_or_else(|| "lead".to_owned()),
            title_sentence: s_field(v, "title_sentence"),
            schedule: s_field(v, "schedule"),
            enabled: bool_field(v, "enabled"),
            fail_count: usize_field(v, "fail_count"),
            thread_id: opt_s_field(v, "thread_id"),
            last_run_at: opt_s_field(v, "last_run_at"),
            last_status: opt_s_field(v, "last_status"),
            next_run_at: opt_s_field(v, "next_run_at"),
            running_since: opt_s_field(v, "running_since"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    pub id: String,
    pub resident: bool,
    pub size_bytes: Option<u64>,
    pub available: bool,
    pub missing_reason: Option<String>,
}

impl ModelRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        Some(Self {
            id: s_field(v, "id"),
            resident: bool_field(v, "resident"),
            size_bytes: u64_opt_field(v, "size_bytes"),
            available: bool_field(v, "available"),
            missing_reason: opt_s_field(v, "missing_reason"),
        })
    }

    pub fn from_models_info(info: &ModelsInfo) -> Vec<Self> {
        info.models
            .iter()
            .map(|m| Self {
                id: clean_one(&m.id),
                resident: m.resident || info.model_resident.as_deref() == Some(m.id.as_str()),
                size_bytes: m.size_bytes,
                available: m.available,
                missing_reason: m.missing_reason.as_deref().map(clean_one),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub vpath: String,
    pub role: String,
    pub artifact_id: Option<String>,
    pub thread_id: Option<String>,
}

impl FileRow {
    /// Intentionally ignores `created_at` because produced files report current time.
    pub fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        Some(Self {
            id: s_field(v, "id"),
            name: s_field(v, "name"),
            kind: s_field(v, "kind"),
            vpath: s_field(v, "vpath"),
            role: s_field(v, "role"),
            artifact_id: opt_s_field(v, "artifact_id"),
            thread_id: opt_s_field(v, "thread_id"),
        })
    }
}

/// First `@word` matching a coworker's id or name (case-insensitive), else `"lead"`.
pub fn infer_coworker_id(text: &str, crew: &[Mate]) -> String {
    let mut rest = text;
    while let Some(pos) = rest.find('@') {
        let after = &rest[pos + 1..];
        let token_len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        let token = &after[..token_len];
        if !token.is_empty() {
            let lower = token.to_ascii_lowercase();
            if let Some(mate) = crew
                .iter()
                .find(|m| m.id.eq_ignore_ascii_case(&lower) || m.name.eq_ignore_ascii_case(&lower))
            {
                return mate.id.clone();
            }
        }
        rest = &after[token_len..];
    }
    "lead".to_owned()
}

/// Remove one leading `@id ` or `@name ` mention from a prompt or thread title.
pub fn strip_leading_mention(text: &str, crew: &[Mate]) -> String {
    let trimmed = text.trim_start();
    let Some(after) = trimmed.strip_prefix('@') else {
        return trimmed.to_owned();
    };
    let Some(space_idx) = after.find(char::is_whitespace) else {
        return trimmed.to_owned();
    };
    let token = &after[..space_idx];
    let matches_mate = crew
        .iter()
        .any(|m| m.id.eq_ignore_ascii_case(token) || m.name.eq_ignore_ascii_case(token));
    if matches_mate {
        after[space_idx..].trim_start().to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    Email,
    Files,
    Memory,
    Undo,
    Step,
    Edit,
    Command,
    DiveRun,
    DiveAction,
    Message,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: String,
    pub card: Option<BoundApprovalCard>,
    pub kind: AskKind,
    pub who: String,
    pub title: String,
    pub note: String,
    pub item_id: Option<String>,
    pub run_id: Option<String>,
    pub thread_id: Option<String>,
    pub at: Option<String>,
}

fn first_str_in(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str) {
            let c = clean_one(s);
            if !c.is_empty() {
                return Some(c);
            }
        }
    }
    None
}

fn resolve_ask_who(
    kind: AskKind,
    inbox: Option<&InboxRow>,
    threads: &[ThreadRow],
    routines: &[RoutineRow],
    crew: &[Mate],
) -> String {
    if let Some(tid) = inbox.and_then(|i| i.thread_id.as_deref()) {
        if let Some(t) = threads.iter().find(|t| t.thread_id == tid) {
            if !t.who.is_empty() {
                return t.who.clone();
            }
            return infer_coworker_id(&t.title, crew);
        }
    }
    if let Some(rid) = inbox.and_then(|i| i.routine_id.as_deref()) {
        if let Some(r) = routines.iter().find(|r| r.id == rid) {
            return r.bot_id.clone();
        }
    }
    match kind {
        AskKind::Edit | AskKind::Command => {
            if crew.iter().any(|m| m.id == "engineer") {
                "engineer".to_owned()
            } else {
                "lead".to_owned()
            }
        }
        AskKind::DiveRun | AskKind::DiveAction => "dive".to_owned(),
        _ => "lead".to_owned(),
    }
}

fn classify_card(card: &BoundApprovalCard, inbox: Option<&InboxRow>) -> (AskKind, String, String) {
    let preview = &card.preview;
    let pkind = preview.get("kind").and_then(Value::as_str).unwrap_or("");

    if card.is_email_send {
        let subject = card
            .subject
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("email");
        let title = if let Some(first) = card.to_addrs.first() {
            let extra = card.to_addrs.len().saturating_sub(1);
            if extra > 0 {
                format!("Send “{subject}” to {first} and {extra} more")
            } else {
                format!("Send “{subject}” to {first}")
            }
        } else {
            format!("Send “{subject}”")
        };
        return (AskKind::Email, title, "Leaves this device".to_owned());
    }
    if pkind == "file_ops" {
        let moves = preview
            .pointer("/counts/move")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let title = if moves > 0 {
            format!("Move {moves} files")
        } else {
            let ops = preview
                .get("ops")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            format!("Change {ops} files")
        };
        return (AskKind::Files, title, "Can be undone".to_owned());
    }
    if pkind == "memory" {
        let n = preview
            .get("entries")
            .or_else(|| preview.get("items"))
            .or_else(|| preview.get("changes"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .or_else(|| {
                preview
                    .get("count")
                    .and_then(Value::as_u64)
                    .and_then(|c| usize::try_from(c).ok())
            })
            .unwrap_or(1);
        let title = if n == 1 {
            "Remember one thing".to_owned()
        } else {
            format!("Remember {n} things")
        };
        return (AskKind::Memory, title, "Stays on this device".to_owned());
    }
    if pkind == "undo" {
        let label =
            first_str_in(preview, &["label", "title"]).unwrap_or_else(|| "change".to_owned());
        let ops = preview.get("op_count").and_then(Value::as_u64).unwrap_or(0);
        return (
            AskKind::Undo,
            format!("Undo “{label}”"),
            format!("{ops} changes go back"),
        );
    }
    if card.tool == "code.edit" {
        let path = first_str_in(preview, &["path", "file"]).unwrap_or_else(|| "file".to_owned());
        let (folder, name) = split_folder_name(&path);
        let verb = if preview
            .get("create")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "Create"
        } else {
            "Change"
        };
        return (AskKind::Edit, format!("{verb} {name}"), folder);
    }
    if card.tool == "code.run" {
        let argv = preview
            .get("argv")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(clean_one)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .or_else(|| first_str_in(preview, &["cmd", "command"]))
            .unwrap_or_else(|| "command".to_owned());
        return (
            AskKind::Command,
            format!("Run {argv}"),
            "Runs with your rights".to_owned(),
        );
    }
    if card.tool == "dive_run" {
        let app = first_str_in(preview, &["target_app", "app"]).unwrap_or_else(|| "app".to_owned());
        let note = match preview.get("mode").and_then(Value::as_str).unwrap_or("") {
            "dry_run" => "Only shows what it would do",
            "background" => "Works without your mouse",
            "drive" => "Uses your mouse and keyboard",
            _ => "Uses this computer",
        };
        return (
            AskKind::DiveRun,
            format!("Let Dive use {app}"),
            note.to_owned(),
        );
    }
    if card.tool == "dive_action" {
        let app = first_str_in(preview, &["target_app", "app"]).unwrap_or_else(|| "app".to_owned());
        let title = if !card.summary.is_empty() {
            clean_one(&card.summary)
        } else {
            inbox
                .map(|i| i.title.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Confirm action".to_owned())
        };
        return (AskKind::DiveAction, title, format!("In {app}"));
    }
    let title = if !card.summary.is_empty() {
        clean_one(&card.summary)
    } else {
        inbox
            .map(|i| i.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Needs your approval".to_owned())
    };
    (
        AskKind::Step,
        title,
        "Asks because it changes something".to_owned(),
    )
}

fn split_folder_name(path: &str) -> (String, String) {
    let norm = path.replace('\\', "/");
    match norm.rsplit_once('/') {
        Some((dir, file)) if !file.is_empty() => (dir.to_owned(), file.to_owned()),
        _ => (String::new(), norm),
    }
}

/// Build the ordered `Ask` list, oldest first, joining approvals and inbox rows.
pub fn build_asks(
    approvals: &[ApprovalRequest],
    inbox: &[InboxRow],
    threads: &[ThreadRow],
    routines: &[RoutineRow],
    crew: &[Mate],
) -> Vec<Ask> {
    let mut out = Vec::new();

    for req in approvals {
        let card = BoundApprovalCard::from_request(req);
        let matched = inbox
            .iter()
            .find(|row| row.approval_id.as_deref() == Some(card.approval_id.as_str()));
        let (kind, title, note) = classify_card(&card, matched);
        let who = resolve_ask_who(kind, matched, threads, routines, crew);
        out.push(Ask {
            id: card.approval_id.clone(),
            item_id: matched.map(|i| i.item_id.clone()),
            run_id: matched.and_then(|i| i.run_id.clone()),
            thread_id: matched.and_then(|i| i.thread_id.clone()),
            at: matched.and_then(|i| i.created_at.clone()),
            card: Some(card),
            kind,
            who,
            title,
            note,
        });
    }

    for row in inbox {
        if row.tab == "needs_you" && row.resolved_at.is_none() && row.approval_id.is_none() {
            let who = resolve_ask_who(AskKind::Message, Some(row), threads, routines, crew);
            out.push(Ask {
                id: row.item_id.clone(),
                card: None,
                kind: AskKind::Message,
                who,
                title: row.title.clone(),
                note: row.summary.clone(),
                item_id: Some(row.item_id.clone()),
                run_id: row.run_id.clone(),
                thread_id: row.thread_id.clone(),
                at: row.created_at.clone(),
            });
        }
    }

    out.sort_by(|a, b| match (a.at.as_deref(), b.at.as_deref()) {
        (Some(ta), Some(tb)) => ta.cmp(tb),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    out
}

/// Pure-std RFC 3339 timestamp parser returning Unix seconds.
pub fn parse_rfc3339_unix(at: &str) -> Option<i64> {
    let (unix, _) = parse_rfc3339_parts(at)?;
    Some(unix)
}

fn parse_rfc3339_parts(at: &str) -> Option<(i64, i32)> {
    let s = at.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut rest = s.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = after_dot.get(digits..)?;
    }
    let offset_secs: i32 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else {
        let sign_b = rest.as_bytes().first()?;
        let sign = match sign_b {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let off = rest.get(1..)?;
        let (oh_s, om_s) = if off.len() == 5 && off.as_bytes().get(2) == Some(&b':') {
            (off.get(0..2)?, off.get(3..5)?)
        } else if off.len() == 4 {
            (off.get(0..2)?, off.get(2..4)?)
        } else {
            return None;
        };
        let oh: i32 = oh_s.parse().ok()?;
        let om: i32 = om_s.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    };

    let days = days_from_civil(year, month, day);
    let local_secs = days * 86_400 + hour * 3600 + min * 60 + sec;
    let unix = local_secs - i64::from(offset_secs);
    Some((unix, offset_secs))
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// Local UTC offset in seconds for `unix` using the OS timezone database via `chrono::Local`.
pub fn local_offset_secs(unix: i64) -> i32 {
    use chrono::Offset as _;
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .offset()
                .fix()
                .local_minus_utc()
        })
        .unwrap_or(0)
}

/// Format relative age using an explicit UTC offset (in seconds) for the `12 Dec` fallback.
pub fn ago_with_offset(at: &str, now_unix: i64, offset_secs: i32) -> String {
    let Some(ts) = parse_rfc3339_unix(at) else {
        return String::new();
    };
    let diff = now_unix.saturating_sub(ts);
    if diff < 60 {
        return "now".to_owned();
    }
    if diff < 3600 {
        return format!("{}m", diff / 60);
    }
    if diff < 86_400 {
        return format!("{}h", diff / 3600);
    }
    if diff < 7 * 86_400 {
        return format!("{}d", diff / 86_400);
    }
    let local_ts = ts.saturating_add(i64::from(offset_secs));
    let (_, m, d) = civil_from_days(local_ts.div_euclid(86_400));
    let month_name = MONTHS
        .get(m.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    format!("{d} {month_name}")
}

/// Format relative age: `now` (<60 s), `8m`, `3h`, `2d`, then local `12 Dec`.
pub fn ago(at: &str, now_unix: i64) -> String {
    let Some(ts) = parse_rfc3339_unix(at) else {
        return String::new();
    };
    ago_with_offset(at, now_unix, local_offset_secs(ts))
}

/// Format `HH:MM` from an RFC 3339 timestamp converted to the given UTC offset (in seconds).
/// Converts every timestamp, including ones with explicit offsets.
pub fn clock_with_offset(at: &str, offset_secs: i32) -> String {
    let Some((unix, _)) = parse_rfc3339_parts(at) else {
        return String::new();
    };
    let local = unix.saturating_add(i64::from(offset_secs));
    let secs_of_day = local.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    format!("{hour:02}:{min:02}")
}

/// Format `HH:MM` in the computer's local time for any RFC 3339 timestamp.
pub fn clock(at: &str) -> String {
    let Some((unix, _)) = parse_rfc3339_parts(at) else {
        return String::new();
    };
    clock_with_offset(at, local_offset_secs(unix))
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_rfc3339() -> String {
    let secs = now_unix_secs();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}
