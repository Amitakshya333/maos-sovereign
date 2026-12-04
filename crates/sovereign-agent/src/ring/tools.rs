use crate::artifacts::ArtifactRegistry;
use crate::ring::extract::DocExtractor;
use crate::ring::filehost::{sha256_file, FileHost};
use crate::ring::fsops::{
    apply_batch, plan_batch, undo_journal, validate_entry_name, Batch, BatchApplyMeta, BatchOpKind,
    BatchRequest,
};
use crate::ring::mail::{
    build_email_preview, extract_bare_email_from_header, normalize_thread_key, strip_html_to_text,
    wrap_evidence, DraftAttachmentCheck, DraftCheckInput, MailPolicy, MailPolicyConfig, MailReader,
    MailSearchItem, MailSearchQuery, MailTransport, EVIDENCE_PREFIX, EVIDENCE_SUFFIX,
};
use crate::ring::memory::lookup_contacts;
use crate::ring::policy::{check_pins, vpath_matches_pin};
use crate::ring::roots::RingRoots;
use crate::ring::store::RingStore;
use crate::ring::types::{
    now_utc_rfc3339, ConflictPolicy, ContactRecord, ContactRow, DraftId, DraftRow, DraftStatus,
    Effect, EmailAttachmentMeta, FileMeta, FileRecord, FileRef, MailSummaryRecord, PlanPins,
    RingError, RingResult, SearchQuery, SearchSort, Taint, TaintLevel, TaintSource, UndoPreview,
    VPath,
};
use crate::ring::verify::{check_numerals, substitute_facts, VerifierReport};
use crate::tools::{execute_tool_call_with_evidence, ToolDependencies, MAX_TOOL_OUTPUT_BYTES};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sovereign_types::ToolCall;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

const MAX_ENUM_HANDLES: usize = 120;
const MAX_MOVED_IN_RESULT: usize = 20;
const READ_DOCUMENT_MAX_BYTES: u64 = 20 * 1024 * 1024;
const READ_DOCUMENT_DEFAULT_CHARS: usize = 3000;
const DEFAULT_DELEGATION_BOTS: &[&str] = &["analyst", "engineer", "doc-writer", "inspector"];

pub struct RingToolSpec {
    pub name: &'static str,
    pub effect: Effect,
    pub schema: fn(&SchemaCtx) -> Value,
}

#[derive(Debug, Clone)]
pub struct SchemaCtx {
    pub handles: BTreeMap<String, FileRecord>,
    pub next_handle: usize,
    pub from_model_fill: bool,
    pub messages: BTreeMap<String, MailSummaryRecord>,
    pub next_msg_handle: usize,
    pub contacts: BTreeMap<String, ContactRecord>,
    pub next_contact_handle: usize,
    pub drafts: Vec<String>,
    pub allowed_bots: Vec<String>,
}

impl Default for SchemaCtx {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaCtx {
    pub fn new() -> Self {
        Self {
            handles: BTreeMap::new(),
            next_handle: 1,
            from_model_fill: false,
            messages: BTreeMap::new(),
            next_msg_handle: 1,
            contacts: BTreeMap::new(),
            next_contact_handle: 1,
            drafts: Vec::new(),
            allowed_bots: Vec::new(),
        }
    }

    pub fn register_message(&mut self, item: MailSearchItem) -> MailSummaryRecord {
        for rec in self.messages.values() {
            if rec.backend_id == item.backend_id {
                return rec.clone();
            }
        }
        let h = format!("m{}", self.next_msg_handle);
        self.next_msg_handle += 1;
        let snippet: String = item.snippet.chars().take(160).collect();
        let thread_key = normalize_thread_key(&item.subject);
        let rec = MailSummaryRecord {
            h: h.clone(),
            backend_id: item.backend_id,
            from: item.from,
            to: item.to,
            subject: item.subject,
            date: item.date,
            snippet,
            has_attachments: item.has_attachments,
            thread_key,
        };
        self.messages.insert(h, rec.clone());
        rec
    }

    pub fn register_contact(&mut self, row: &ContactRow) -> ContactRecord {
        for rec in self.contacts.values() {
            if rec.email.eq_ignore_ascii_case(&row.email) {
                return rec.clone();
            }
        }
        let h = format!("c{}", self.next_contact_handle);
        self.next_contact_handle += 1;
        let rec = ContactRecord {
            h: h.clone(),
            name: row.name.clone(),
            email: row.email.clone(),
            role: row.role.clone(),
        };
        self.contacts.insert(h, rec.clone());
        rec
    }

    pub fn message_handle_enum(&self) -> Option<Vec<String>> {
        sorted_prefixed_handles(&self.messages, 'm')
    }

    pub fn contact_handle_enum(&self) -> Option<Vec<String>> {
        sorted_prefixed_handles(&self.contacts, 'c')
    }

    pub fn register_file(&mut self, meta: FileMeta) -> FileRecord {
        for rec in self.handles.values() {
            if rec.path == meta.path {
                return rec.clone();
            }
        }
        let h = format!("f{}", self.next_handle);
        self.next_handle += 1;
        let rec = FileRecord {
            h: h.clone(),
            path: meta.path,
            name: meta.name,
            ext: meta.ext,
            size: meta.size,
            modified: meta.modified,
            is_dir: meta.is_dir,
        };
        self.handles.insert(h, rec.clone());
        rec
    }

    pub fn file_handle_enum(&self) -> Option<Vec<String>> {
        if self.handles.is_empty() {
            return None;
        }
        let mut keys: Vec<(usize, String)> = self
            .handles
            .keys()
            .map(|k| {
                let n = k
                    .strip_prefix('f')
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(usize::MAX);
                (n, k.clone())
            })
            .collect();
        keys.sort_by_key(|(n, _)| *n);
        Some(
            keys.into_iter()
                .take(MAX_ENUM_HANDLES)
                .map(|(_, k)| k)
                .collect(),
        )
    }

    pub fn update_moved_handle(&mut self, from: &VPath, to: &VPath) {
        for rec in self.handles.values_mut() {
            if &rec.path == from {
                rec.path = to.clone();
                if let Some(name) = to.file_name() {
                    rec.name = name.to_owned();
                    rec.ext = Path::new(name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                }
            }
        }
    }

    pub fn remove_handle_by_path(&mut self, path: &VPath) {
        self.handles.retain(|_, rec| &rec.path != path);
    }
}

fn sorted_prefixed_handles<V>(map: &BTreeMap<String, V>, prefix: char) -> Option<Vec<String>> {
    if map.is_empty() {
        return None;
    }
    let mut keys: Vec<(usize, String)> = map
        .keys()
        .map(|k| {
            let n = k
                .strip_prefix(prefix)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(usize::MAX);
            (n, k.clone())
        })
        .collect();
    keys.sort_by_key(|(n, _)| *n);
    Some(
        keys.into_iter()
            .take(MAX_ENUM_HANDLES)
            .map(|(_, k)| k)
            .collect(),
    )
}

pub struct DocToolCtx<'a> {
    pub extractor: Option<&'a dyn DocExtractor>,
    pub tool_deps: Option<&'a ToolDependencies>,
    pub allow_vision: bool,
}

pub struct MailToolCtx<'a> {
    pub mail_config: &'a MailPolicyConfig,
    pub mail_transport: Option<&'a dyn MailTransport>,
    pub mail_reader: Option<&'a dyn MailReader>,
    pub artifacts: Option<&'a ArtifactRegistry>,
    pub run_artifacts: &'a [String],
    pub user_attachments: &'a [String],
    pub evidence: &'a str,
    pub facts: &'a BTreeMap<String, String>,
}

pub struct ToolRunCtx<'a> {
    pub host: &'a dyn FileHost,
    pub roots: &'a RingRoots,
    pub store: &'a RingStore,
    pub pins: &'a PlanPins,
    pub schema_ctx: &'a mut SchemaCtx,
    pub run_id: &'a str,
    pub step_id: &'a str,
    pub user_id: &'a str,
}

#[derive(Debug, Clone)]
pub enum PreparedAction {
    Batch {
        batch: Box<Batch>,
        label: String,
        duplicates_ignored: Vec<String>,
        in_scope_handles: Vec<String>,
        is_copy: bool,
        is_trash: bool,
        is_mkdir: bool,
    },
    Undo {
        journal_id: String,
    },
    EmailSend {
        draft_id: String,
    },
}

#[derive(Debug, Clone)]
pub enum PreviewOutcome {
    Result {
        value: Value,
        taint_added: Vec<Taint>,
    },
    Approval {
        preview: Value,
        prepared: Box<PreparedAction>,
    },
}

pub static RING_FS_TOOLS: &[RingToolSpec] = &[
    RingToolSpec {
        name: "list_dir",
        effect: Effect::Read,
        schema: schema_list_dir,
    },
    RingToolSpec {
        name: "search_files",
        effect: Effect::Read,
        schema: schema_search_files,
    },
    RingToolSpec {
        name: "move_files",
        effect: Effect::LocalWrite,
        schema: schema_move_or_copy_files,
    },
    RingToolSpec {
        name: "copy_files",
        effect: Effect::LocalWrite,
        schema: schema_move_or_copy_files,
    },
    RingToolSpec {
        name: "rename_files",
        effect: Effect::LocalWrite,
        schema: schema_rename_files,
    },
    RingToolSpec {
        name: "make_dir",
        effect: Effect::LocalWrite,
        schema: schema_make_dir,
    },
    RingToolSpec {
        name: "trash_files",
        effect: Effect::LocalWrite,
        schema: schema_trash_files,
    },
    RingToolSpec {
        name: "undo_last",
        effect: Effect::Meta,
        schema: schema_undo_last,
    },
];

pub static RING_MAIL_TOOLS: &[RingToolSpec] = &[
    RingToolSpec {
        name: "email_search",
        effect: Effect::Read,
        schema: schema_email_search,
    },
    RingToolSpec {
        name: "email_read",
        effect: Effect::Read,
        schema: schema_email_read,
    },
    RingToolSpec {
        name: "contacts_lookup",
        effect: Effect::Read,
        schema: schema_contacts_lookup,
    },
    RingToolSpec {
        name: "email_draft",
        effect: Effect::Artifact,
        schema: schema_email_draft,
    },
    RingToolSpec {
        name: "email_send",
        effect: Effect::Send,
        schema: schema_email_send,
    },
];

pub static RING_DOC_AND_AGENT_TOOLS: &[RingToolSpec] = &[
    RingToolSpec {
        name: "read_document",
        effect: Effect::Read,
        schema: schema_read_document,
    },
    RingToolSpec {
        name: "ask_agent",
        effect: Effect::Meta,
        schema: schema_ask_agent,
    },
    RingToolSpec {
        name: "notify_user",
        effect: Effect::Meta,
        schema: schema_notify_user,
    },
    RingToolSpec {
        name: "kb_search",
        effect: Effect::Read,
        schema: schema_kb_search,
    },
    RingToolSpec {
        name: "verify_calculation",
        effect: Effect::Read,
        schema: schema_verify_calculation,
    },
    RingToolSpec {
        name: "make_xlsx",
        effect: Effect::Artifact,
        schema: schema_make_xlsx,
    },
    RingToolSpec {
        name: "make_docx",
        effect: Effect::Artifact,
        schema: schema_make_docx,
    },
    RingToolSpec {
        name: "make_pptx",
        effect: Effect::Artifact,
        schema: schema_make_pptx,
    },
];

pub fn find_tool(name: &str) -> Option<&'static RingToolSpec> {
    RING_FS_TOOLS
        .iter()
        .chain(RING_MAIL_TOOLS.iter())
        .chain(RING_DOC_AND_AGENT_TOOLS.iter())
        .find(|t| t.name == name)
}

pub fn format_tool_output_for_model(tool_name: &str, value: &Value) -> String {
    let cap = match tool_name {
        "kb_search" | "search_files" | "list_dir" => MAX_TOOL_OUTPUT_BYTES * 2,
        _ => MAX_TOOL_OUTPUT_BYTES,
    };
    let s = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned());
    if s.len() <= cap {
        return s;
    }
    let marker = "... [truncated]";
    let keep = cap.saturating_sub(marker.len());
    let mut end = keep.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{marker}", &s[..end])
}

fn file_ref_schema(ctx: &SchemaCtx) -> Value {
    match ctx.file_handle_enum() {
        Some(handles) => json!({ "type": "string", "enum": handles }),
        None => json!({ "type": "string" }),
    }
}

fn schema_list_dir(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "additionalProperties": false,
        "properties": {
            "path": { "type": "string" },
            "depth": { "type": "integer", "minimum": 1, "maximum": 3 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
        }
    })
}

fn schema_search_files(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["root"],
        "additionalProperties": false,
        "properties": {
            "root": { "type": "string" },
            "name_glob": { "type": "string", "maxLength": 80 },
            "name_contains": { "type": "string", "maxLength": 80 },
            "content_query": { "type": "string", "maxLength": 120 },
            "types": {
                "type": "array",
                "maxItems": 6,
                "items": { "enum": ["pdf", "docx", "xlsx", "pptx", "csv", "txt", "image", "other"] }
            },
            "modified_after": { "type": "string", "maxLength": 20 },
            "modified_before": { "type": "string", "maxLength": 20 },
            "min_size_kb": { "type": "integer", "minimum": 0 },
            "max_size_kb": { "type": "integer", "minimum": 0 },
            "recursive": { "type": "boolean" },
            "sort": { "enum": ["name", "modified_desc", "size_desc"] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
        }
    })
}

fn schema_move_or_copy_files(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["dest", "groups"],
        "additionalProperties": false,
        "properties": {
            "dest": { "type": "string" },
            "groups": {
                "type": "array",
                "minItems": 1,
                "maxItems": 40,
                "items": {
                    "type": "object",
                    "required": ["folder", "files"],
                    "additionalProperties": false,
                    "properties": {
                        "folder": { "type": "string", "maxLength": 80 },
                        "files": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 200,
                            "items": file_ref_schema(ctx)
                        }
                    }
                }
            },
            "on_conflict": { "enum": ["rename", "skip"] }
        }
    })
}

fn schema_rename_files(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["renames"],
        "additionalProperties": false,
        "properties": {
            "renames": {
                "type": "array",
                "minItems": 1,
                "maxItems": 100,
                "items": {
                    "type": "object",
                    "required": ["file", "new_name"],
                    "additionalProperties": false,
                    "properties": {
                        "file": file_ref_schema(ctx),
                        "new_name": { "type": "string", "minLength": 1, "maxLength": 120 }
                    }
                }
            },
            "on_conflict": { "enum": ["rename", "skip"] }
        }
    })
}

fn schema_make_dir(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["paths"],
        "additionalProperties": false,
        "properties": {
            "paths": {
                "type": "array",
                "minItems": 1,
                "maxItems": 20,
                "items": { "type": "string" }
            }
        }
    })
}

fn schema_trash_files(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["files"],
        "additionalProperties": false,
        "properties": {
            "files": {
                "type": "array",
                "minItems": 1,
                "maxItems": 200,
                "items": file_ref_schema(ctx)
            },
            "reason": { "type": "string", "maxLength": 120 }
        }
    })
}

fn schema_undo_last(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "journal": { "type": "string" }
        }
    })
}

fn schema_email_search(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["query"],
        "additionalProperties": false,
        "properties": {
            "query": { "type": "string", "maxLength": 120 },
            "from": { "type": "string", "maxLength": 120 },
            "since": { "type": "string", "maxLength": 20 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
        }
    })
}

fn schema_email_read(ctx: &SchemaCtx) -> Value {
    let msg_prop = match ctx.message_handle_enum() {
        Some(handles) => json!({ "type": "string", "enum": handles }),
        None => json!({ "type": "string" }),
    };
    json!({
        "type": "object",
        "required": ["message"],
        "additionalProperties": false,
        "properties": {
            "message": msg_prop,
            "max_chars": { "type": "integer", "minimum": 500, "maximum": 6000 }
        }
    })
}

fn schema_contacts_lookup(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["query"],
        "additionalProperties": false,
        "properties": {
            "query": { "type": "string", "maxLength": 80 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 5 }
        }
    })
}

fn schema_email_draft(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["to", "subject", "body"],
        "additionalProperties": false,
        "properties": {
            "to": {
                "type": "array",
                "minItems": 1,
                "maxItems": 5,
                "items": { "type": "string" }
            },
            "cc": {
                "type": "array",
                "maxItems": 5,
                "items": { "type": "string" }
            },
            "subject": { "type": "string", "minLength": 1, "maxLength": 150 },
            "body": { "type": "string", "minLength": 1, "maxLength": 6000 },
            "attachments": {
                "type": "array",
                "maxItems": 5,
                "items": { "type": "string" }
            },
            "in_reply_to": { "type": "string" }
        }
    })
}

fn schema_email_send(ctx: &SchemaCtx) -> Value {
    let draft_prop = if ctx.drafts.is_empty() {
        json!({ "type": "string" })
    } else {
        json!({ "type": "string", "enum": ctx.drafts })
    };
    json!({
        "type": "object",
        "required": ["draft"],
        "additionalProperties": false,
        "properties": {
            "draft": draft_prop
        }
    })
}

fn schema_read_document(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["file"],
        "additionalProperties": false,
        "properties": {
            "file": file_ref_schema(ctx),
            "page": { "type": "integer", "minimum": 1 },
            "max_chars": { "type": "integer", "minimum": 500, "maximum": 6000 }
        }
    })
}

fn schema_ask_agent(ctx: &SchemaCtx) -> Value {
    let bot_enum: Vec<Value> = if ctx.allowed_bots.is_empty() {
        DEFAULT_DELEGATION_BOTS
            .iter()
            .map(|b| Value::String((*b).to_owned()))
            .collect()
    } else {
        ctx.allowed_bots
            .iter()
            .map(|b| Value::String(b.clone()))
            .collect()
    };
    let inputs_item = file_ref_schema(ctx);
    json!({
        "type": "object",
        "required": ["bot_id", "task"],
        "additionalProperties": false,
        "properties": {
            "bot_id": { "type": "string", "enum": bot_enum },
            "task": { "type": "string", "minLength": 1, "maxLength": 400 },
            "inputs": { "type": "array", "maxItems": 10, "items": inputs_item }
        }
    })
}

fn schema_notify_user(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["title"],
        "additionalProperties": false,
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 60 },
            "body": { "type": "string", "maxLength": 200 },
            "level": { "type": "string", "enum": ["info", "success", "warning"] }
        }
    })
}

fn schema_kb_search(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["query"],
        "additionalProperties": false,
        "properties": {
            "query": { "type": "string", "minLength": 1, "maxLength": 200 },
            "limit": { "type": "integer", "minimum": 5, "maximum": 8 }
        }
    })
}

fn schema_verify_calculation(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [
            "source_hash", "unit", "expected_count", "expected_sum_squares",
            "expected_mean_square", "expected_rms", "expected_rounded_rms",
            "warning_threshold", "critical_threshold", "warning_rows", "critical_rows"
        ],
        "additionalProperties": false,
        "properties": {
            "csv": { "type": "string" },
            "csv_path": { "type": "string" },
            "source_hash": { "type": "string" },
            "measurement_field": { "type": "string" },
            "unit": { "type": "string" },
            "expected_count": { "type": "integer" },
            "expected_sum_squares": { "type": "number" },
            "expected_mean_square": { "type": "number" },
            "expected_rms": { "type": "number" },
            "expected_rounded_rms": { "type": "number" },
            "rounding_decimals": { "type": "integer" },
            "warning_threshold": { "type": "number" },
            "critical_threshold": { "type": "number" },
            "warning_rows": { "type": "array", "items": { "type": "integer" } },
            "critical_rows": { "type": "array", "items": { "type": "integer" } }
        }
    })
}

fn schema_make_xlsx(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["sheet_name", "headers", "rows"],
        "additionalProperties": false,
        "properties": {
            "filename": { "type": "string" },
            "sheet_name": { "type": "string" },
            "headers": { "type": "array", "items": { "type": "string" } },
            "rows": { "type": "array", "items": { "type": "array" } }
        }
    })
}

fn schema_make_docx(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["title", "sections"],
        "additionalProperties": false,
        "properties": {
            "filename": { "type": "string" },
            "title": { "type": "string" },
            "subtitle": { "type": "string" },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["heading", "paragraphs"],
                    "properties": {
                        "heading": { "type": "string" },
                        "paragraphs": { "type": "array", "items": { "type": "string" } }
                    }
                }
            }
        }
    })
}

fn schema_make_pptx(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["deck_title", "slides"],
        "additionalProperties": false,
        "properties": {
            "filename": { "type": "string" },
            "deck_title": { "type": "string" },
            "slides": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["title", "bullets"],
                    "properties": {
                        "title": { "type": "string" },
                        "bullets": { "type": "array", "items": { "type": "string" } }
                    }
                }
            }
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListDirArgs {
    path: String,
    #[serde(default = "default_depth")]
    depth: u8,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_depth() -> u8 {
    1
}
fn default_limit() -> usize {
    100
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveGroupArg {
    folder: String,
    files: Vec<FileRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveOrCopyArgs {
    dest: String,
    #[serde(default)]
    groups: Option<Vec<MoveGroupArg>>,
    #[serde(default)]
    files: Option<Vec<FileRef>>,
    #[serde(default)]
    auto_group: Option<String>,
    #[serde(default)]
    on_conflict: ConflictPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameItemArg {
    file: FileRef,
    new_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameArgs {
    renames: Vec<RenameItemArg>,
    #[serde(default)]
    on_conflict: ConflictPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeDirArgs {
    paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrashArgs {
    files: Vec<FileRef>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoArgs {
    #[serde(default)]
    journal: Option<String>,
}

pub async fn preview(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    preview_with_extra(name, args, ctx, None, None).await
}

pub async fn preview_with_mail(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    preview_with_extra(name, args, ctx, mail_ctx, None).await
}

pub async fn preview_with_extra(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    match name {
        "list_dir" => preview_list_dir(args, ctx).await,
        "search_files" => preview_search_files(args, ctx).await,
        "read_document" => preview_read_document(args, ctx, doc_ctx).await,
        "move_files" => preview_move_or_copy(args, ctx, BatchOpKind::Move).await,
        "copy_files" => preview_move_or_copy(args, ctx, BatchOpKind::Copy).await,
        "rename_files" => preview_rename_files(args, ctx).await,
        "make_dir" => preview_make_dir(args, ctx).await,
        "trash_files" => preview_trash_files(args, ctx).await,
        "undo_last" => preview_undo_last(args, ctx).await,
        "email_search" => preview_email_search(args, ctx, mail_ctx).await,
        "email_read" => preview_email_read(args, ctx, mail_ctx).await,
        "contacts_lookup" => preview_contacts_lookup(args, ctx).await,
        "email_draft" => preview_email_draft(args, ctx, mail_ctx).await,
        "email_send" => preview_email_send(args, ctx, mail_ctx).await,
        "notify_user" => preview_notify_user(args).await,
        "kb_search" | "verify_calculation" | "make_xlsx" | "make_docx" | "make_pptx" => {
            preview_reused_tool(name, args, ctx, doc_ctx).await
        }
        "ask_agent" => Err(RingError::internal(
            "ask_agent must be dispatched through RingRuntime delegation",
        )),
        other => Err(RingError::invalid_input(format!(
            "unknown ring tool '{other}'"
        ))),
    }
}

pub async fn apply(
    name: &str,
    prepared: PreparedAction,
    exclude_ops: &[usize],
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<Value> {
    match (name, prepared) {
        (
            "move_files" | "copy_files" | "rename_files" | "make_dir" | "trash_files",
            PreparedAction::Batch {
                batch,
                label,
                duplicates_ignored,
                in_scope_handles,
                is_copy,
                is_trash,
                is_mkdir,
            },
        ) => {
            let res = apply_batch(
                ctx.host,
                ctx.store,
                &batch,
                exclude_ops,
                BatchApplyMeta {
                    run_id: ctx.run_id,
                    step_id: ctx.step_id,
                    user_id: ctx.user_id,
                    label: &label,
                },
            )
            .await?;

            let mut touched_handles: HashSet<String> = HashSet::new();
            for entry in &res.moved {
                if !is_copy {
                    for (h, rec) in &ctx.schema_ctx.handles {
                        if rec.path == entry.from {
                            touched_handles.insert(h.clone());
                        }
                    }
                    ctx.schema_ctx.update_moved_handle(&entry.from, &entry.to);
                } else {
                    for (h, rec) in &ctx.schema_ctx.handles {
                        if rec.path == entry.from {
                            touched_handles.insert(h.clone());
                        }
                    }
                }
            }
            if is_trash {
                for item in &batch.ops {
                    if let Some(from) = item.op.from_vpath() {
                        if !exclude_ops.contains(&item.op.idx())
                            && !res.failed.iter().any(|f| f.idx == item.op.idx())
                        {
                            ctx.schema_ctx.remove_handle_by_path(from);
                        }
                    }
                }
            }

            if is_mkdir {
                return Ok(json!({
                    "ok": true,
                    "journal_id": res.journal_id,
                    "applied": res.dirs_created,
                    "dirs_created": res.dirs_created,
                    "skipped": res.skipped,
                    "failed": res.failed,
                }));
            }

            if is_trash {
                return Ok(json!({
                    "ok": true,
                    "journal_id": res.journal_id,
                    "applied": res.applied,
                    "skipped": res.skipped,
                    "failed": res.failed,
                }));
            }

            let unassigned: Vec<String> = in_scope_handles
                .into_iter()
                .filter(|h| !touched_handles.contains(h))
                .collect();
            let moved_clipped: Vec<_> = res.moved.into_iter().take(MAX_MOVED_IN_RESULT).collect();

            Ok(json!({
                "ok": true,
                "journal_id": res.journal_id,
                "applied": res.applied,
                "skipped": res.skipped,
                "failed": res.failed,
                "dirs_created": res.dirs_created,
                "unassigned": unassigned,
                "duplicates_ignored": duplicates_ignored,
                "moved": moved_clipped,
            }))
        }
        ("undo_last", PreparedAction::Undo { journal_id }) => {
            let res = undo_journal(ctx.host, ctx.store, &journal_id, ctx.user_id).await?;
            Ok(json!({
                "ok": true,
                "journal_id": res.journal_id,
                "undone": res.undone,
                "failed": res.failed,
            }))
        }
        _ => Err(RingError::invalid_input(format!(
            "mismatched tool '{name}' and prepared action"
        ))),
    }
}

async fn preview_list_dir(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: ListDirArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let vp = ctx.roots.parse(&parsed.path)?;
    let depth = parsed.depth.clamp(1, 3);
    let limit = parsed.limit.clamp(1, 200);
    let mut entries = match ctx.host.stat(&vp).await? {
        None => Vec::new(),
        Some(_) => ctx.host.list(&vp, depth, limit + 1).await?,
    };
    let truncated = entries.len() > limit;
    if truncated {
        entries.truncate(limit);
    }

    let records: Vec<FileRecord> = entries
        .into_iter()
        .map(|m| ctx.schema_ctx.register_file(m))
        .collect();

    let taint_added = vec![Taint {
        level: TaintLevel::Names,
        source: TaintSource::File,
        source_ref: vp.as_str().to_owned(),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "path": vp,
            "entries": records,
            "truncated": truncated,
        }),
        taint_added,
    })
}

async fn preview_search_files(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawSearchArgs {
        root: String,
        #[serde(default)]
        name_glob: Option<String>,
        #[serde(default)]
        name_contains: Option<String>,
        #[serde(default)]
        content_query: Option<String>,
        #[serde(default)]
        types: Vec<crate::ring::types::FileTypeFilter>,
        #[serde(default)]
        modified_after: Option<String>,
        #[serde(default)]
        modified_before: Option<String>,
        #[serde(default)]
        min_size_kb: Option<u64>,
        #[serde(default)]
        max_size_kb: Option<u64>,
        #[serde(default = "default_true")]
        recursive: bool,
        #[serde(default)]
        sort: SearchSort,
        #[serde(default = "default_limit")]
        limit: usize,
    }
    fn default_true() -> bool {
        true
    }

    let parsed: RawSearchArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let root_vp = ctx.roots.parse(&parsed.root)?;
    let has_content_query = parsed
        .content_query
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    let query = SearchQuery {
        root: root_vp.clone(),
        name_glob: parsed.name_glob,
        name_contains: parsed.name_contains,
        content_query: parsed.content_query,
        types: parsed.types,
        modified_after: parsed.modified_after,
        modified_before: parsed.modified_before,
        min_size_kb: parsed.min_size_kb,
        max_size_kb: parsed.max_size_kb,
        recursive: parsed.recursive,
        sort: parsed.sort,
        limit: parsed.limit.clamp(1, 200),
    };

    let outcome = ctx.host.search(&query).await?;
    let files: Vec<FileRecord> = outcome
        .files
        .into_iter()
        .map(|m| ctx.schema_ctx.register_file(m))
        .collect();
    let count = files.len();

    let taint_added = vec![Taint {
        level: if has_content_query {
            TaintLevel::Content
        } else {
            TaintLevel::Names
        },
        source: TaintSource::File,
        source_ref: root_vp.as_str().to_owned(),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "files": files,
            "count": count,
            "truncated": outcome.truncated,
            "scanned": outcome.scanned,
        }),
        taint_added,
    })
}

async fn preview_move_or_copy(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    kind: BatchOpKind,
) -> RingResult<PreviewOutcome> {
    let parsed: MoveOrCopyArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let dest_vp = ctx.roots.parse(&parsed.dest)?;

    let groups: Vec<MoveGroupArg> = match (parsed.groups, parsed.files, parsed.auto_group) {
        (Some(g), None, None) => g,
        (None, Some(files), Some(by)) => {
            if ctx.schema_ctx.from_model_fill {
                return Err(RingError::invalid_input(
                    "recipe-only auto_group form is not allowed from a model fill call",
                ));
            }
            build_auto_groups(files, &by, ctx)?
        }
        _ => {
            return Err(RingError::invalid_input(
                "expected either 'groups' or recipe-only 'files' + 'auto_group'",
            ));
        }
    };

    if groups.is_empty() || groups.len() > 40 {
        return Err(RingError::invalid_input("groups must have 1..=40 entries"));
    }

    let in_scope_handles: Vec<String> = ctx.schema_ctx.handles.keys().cloned().collect();
    let mut seen_refs: HashSet<String> = HashSet::new();
    let mut duplicates_ignored: Vec<String> = Vec::new();
    let mut requests = Vec::new();

    for group in groups {
        let folder = validate_entry_name(&group.folder, true)?;
        let target_dir = if folder.is_empty() {
            dest_vp.clone()
        } else {
            dest_vp.join(&folder)?
        };
        for fref in group.files {
            let (key, vp) = resolve_file_ref(&fref, ctx)?;
            if !seen_refs.insert(key.clone()) {
                duplicates_ignored.push(key);
                continue;
            }
            if kind == BatchOpKind::Move {
                requests.push(BatchRequest::Move {
                    from: vp,
                    dest_dir: target_dir.clone(),
                });
            } else {
                requests.push(BatchRequest::Copy {
                    from: vp,
                    dest_dir: target_dir.clone(),
                });
            }
        }
    }

    if requests.is_empty() {
        return Err(RingError::invalid_input(
            "no files remain after deduplication",
        ));
    }

    let batch = plan_batch(ctx.host, kind, requests, parsed.on_conflict).await?;
    check_pins(ctx.pins, &batch)?;

    let verb = if kind == BatchOpKind::Move {
        "Move"
    } else {
        "Copy"
    };
    let label = format!("{verb} files under {dest_vp}");
    let preview = serde_json::to_value(&batch.preview)
        .map_err(|e| RingError::internal(format!("failed serializing preview: {e}")))?;

    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::Batch {
            batch: Box::new(batch),
            label,
            duplicates_ignored,
            in_scope_handles,
            is_copy: kind == BatchOpKind::Copy,
            is_trash: false,
            is_mkdir: false,
        }),
    })
}

async fn preview_rename_files(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: RenameArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if parsed.renames.is_empty() || parsed.renames.len() > 100 {
        return Err(RingError::invalid_input(
            "renames must have 1..=100 entries",
        ));
    }

    let in_scope_handles: Vec<String> = ctx.schema_ctx.handles.keys().cloned().collect();
    let mut requests = Vec::with_capacity(parsed.renames.len());
    for item in parsed.renames {
        let (_, vp) = resolve_file_ref(&item.file, ctx)?;
        requests.push(BatchRequest::Rename {
            from: vp,
            new_name: item.new_name,
        });
    }

    let batch = plan_batch(ctx.host, BatchOpKind::Rename, requests, parsed.on_conflict).await?;
    check_pins(ctx.pins, &batch)?;

    let label = format!("Rename {} file(s)", batch.ops.len());
    let preview = serde_json::to_value(&batch.preview)
        .map_err(|e| RingError::internal(format!("failed serializing preview: {e}")))?;

    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::Batch {
            batch: Box::new(batch),
            label,
            duplicates_ignored: Vec::new(),
            in_scope_handles,
            is_copy: false,
            is_trash: false,
            is_mkdir: false,
        }),
    })
}

async fn preview_make_dir(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: MakeDirArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if parsed.paths.is_empty() || parsed.paths.len() > 20 {
        return Err(RingError::invalid_input("paths must have 1..=20 entries"));
    }

    let mut requests = Vec::with_capacity(parsed.paths.len());
    for p in parsed.paths {
        let vp = ctx.roots.parse(&p)?;
        requests.push(BatchRequest::Mkdir { dir: vp });
    }

    let batch = plan_batch(
        ctx.host,
        BatchOpKind::Mkdir,
        requests,
        ConflictPolicy::Rename,
    )
    .await?;
    check_pins(ctx.pins, &batch)?;

    let label = format!("Create {} folder(s)", batch.ops.len());
    let preview = serde_json::to_value(&batch.preview)
        .map_err(|e| RingError::internal(format!("failed serializing preview: {e}")))?;

    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::Batch {
            batch: Box::new(batch),
            label,
            duplicates_ignored: Vec::new(),
            in_scope_handles: Vec::new(),
            is_copy: false,
            is_trash: false,
            is_mkdir: true,
        }),
    })
}

async fn preview_trash_files(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: TrashArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if parsed.files.is_empty() || parsed.files.len() > 200 {
        return Err(RingError::invalid_input("files must have 1..=200 entries"));
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut requests = Vec::with_capacity(parsed.files.len());
    for fref in parsed.files {
        let (key, vp) = resolve_file_ref(&fref, ctx)?;
        if seen.insert(key) {
            requests.push(BatchRequest::Trash { from: vp });
        }
    }

    let batch = plan_batch(
        ctx.host,
        BatchOpKind::Trash,
        requests,
        ConflictPolicy::Rename,
    )
    .await?;
    check_pins(ctx.pins, &batch)?;

    let reason_suffix = parsed
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|r| format!(" ({r})"))
        .unwrap_or_default();
    let label = format!(
        "Move {} file(s) to quarantine{reason_suffix}",
        batch.ops.len()
    );
    let preview = serde_json::to_value(&batch.preview)
        .map_err(|e| RingError::internal(format!("failed serializing preview: {e}")))?;

    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::Batch {
            batch: Box::new(batch),
            label,
            duplicates_ignored: Vec::new(),
            in_scope_handles: Vec::new(),
            is_copy: false,
            is_trash: true,
            is_mkdir: false,
        }),
    })
}

async fn preview_undo_last(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: UndoArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;

    let journal = match parsed.journal {
        Some(id) => ctx
            .store
            .load_journal(&id)?
            .map(|(j, _)| j)
            .ok_or_else(|| {
                RingError::not_found("journal_not_found", format!("journal '{id}' not found"))
            })?,
        None => ctx
            .store
            .newest_undoable_journal(ctx.user_id)?
            .ok_or_else(|| {
                RingError::not_found("journal_not_found", "no undoable journal found")
            })?,
    };

    if journal.user_id != ctx.user_id {
        return Err(RingError::policy_denied("journal belongs to another user"));
    }

    let (_, ops) = ctx
        .store
        .load_journal(&journal.journal_id)?
        .ok_or_else(|| RingError::not_found("journal_not_found", "journal disappeared"))?;
    let done_count = ops
        .iter()
        .filter(|o| o.status == crate::ring::types::OpStatus::Done)
        .count();

    let preview = UndoPreview {
        kind: "undo".to_owned(),
        journal_id: journal.journal_id.clone(),
        label: journal.label,
        op_count: done_count,
    };

    Ok(PreviewOutcome::Approval {
        preview: serde_json::to_value(&preview)
            .map_err(|e| RingError::internal(format!("failed serializing undo preview: {e}")))?,
        prepared: Box::new(PreparedAction::Undo {
            journal_id: journal.journal_id,
        }),
    })
}

fn resolve_file_ref(fref: &FileRef, ctx: &ToolRunCtx<'_>) -> RingResult<(String, VPath)> {
    match fref {
        FileRef::Handle(h) => {
            let rec =
                ctx.schema_ctx.handles.get(h).ok_or_else(|| {
                    RingError::invalid_input(format!("unknown file handle '{h}'"))
                })?;
            Ok((h.clone(), rec.path.clone()))
        }
        FileRef::VPath(vp) => {
            let checked = ctx.roots.parse(vp.as_str())?;
            Ok((checked.as_str().to_owned(), checked))
        }
    }
}

fn build_auto_groups(
    files: Vec<FileRef>,
    by: &str,
    ctx: &ToolRunCtx<'_>,
) -> RingResult<Vec<MoveGroupArg>> {
    let mut grouped: BTreeMap<String, Vec<FileRef>> = BTreeMap::new();
    for fref in files {
        let (key, vp) = resolve_file_ref(&fref, ctx)?;
        let folder = match by {
            "type" => {
                let ext = vp
                    .file_name()
                    .and_then(|n| Path::new(n).extension())
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                type_folder_for_ext(&ext).to_owned()
            }
            "month" => {
                let month = match &fref {
                    FileRef::Handle(h) => ctx
                        .schema_ctx
                        .handles
                        .get(h)
                        .and_then(|r| r.modified.get(0..7))
                        .unwrap_or("Unknown")
                        .to_owned(),
                    _ => "Unknown".to_owned(),
                };
                month
            }
            other => {
                return Err(RingError::invalid_input(format!(
                    "unsupported auto_group '{other}'; expected 'type' or 'month'"
                )));
            }
        };
        let normalized_ref = if FileRef::is_handle_str(&key) {
            FileRef::Handle(key)
        } else {
            FileRef::VPath(vp)
        };
        grouped.entry(folder).or_default().push(normalized_ref);
    }

    Ok(grouped
        .into_iter()
        .map(|(folder, files)| MoveGroupArg { folder, files })
        .collect())
}

fn type_folder_for_ext(ext: &str) -> &'static str {
    match ext {
        "pdf" => "PDF",
        "doc" | "docx" => "Word",
        "xls" | "xlsx" | "csv" => "Spreadsheets",
        "ppt" | "pptx" => "Slides",
        "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" => "Images",
        "txt" | "md" | "log" | "json" => "Text",
        "zip" | "7z" | "rar" | "tar" | "gz" => "Archives",
        _ => "Other",
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailSearchArgs {
    query: String,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default = "default_email_search_limit")]
    limit: usize,
}

fn default_email_search_limit() -> usize {
    10
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailReadArgs {
    message: String,
    #[serde(default = "default_email_max_chars")]
    max_chars: usize,
}

fn default_email_max_chars() -> usize {
    3000
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContactsLookupArgs {
    query: String,
    #[serde(default = "default_contacts_limit")]
    limit: usize,
}

fn default_contacts_limit() -> usize {
    5
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailDraftArgs {
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    subject: String,
    body: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    in_reply_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailSendArgs {
    draft: String,
}

async fn preview_email_search(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: EmailSearchArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let reader = mail_ctx
        .and_then(|m| m.mail_reader)
        .ok_or_else(|| RingError::new("mail_unavailable", "mail reader is unavailable"))?;

    let query = MailSearchQuery {
        query: parsed.query.clone(),
        from: parsed.from,
        since: parsed.since,
        limit: parsed.limit.clamp(1, 20),
    };
    let mut items = reader.search(&query).await?;
    if query.query.trim().is_empty() {
        items.sort_by(|a, b| {
            let a_date = chrono::DateTime::parse_from_rfc3339(&a.date).ok();
            let b_date = chrono::DateTime::parse_from_rfc3339(&b.date).ok();
            b_date
                .cmp(&a_date)
                .then_with(|| a.backend_id.cmp(&b.backend_id))
        });
        items.truncate(1);
    }
    let mut records = Vec::with_capacity(items.len());
    for item in items {
        records.push(ctx.schema_ctx.register_message(item));
    }

    let taint_added = vec![Taint {
        level: TaintLevel::Names,
        source: TaintSource::Email,
        source_ref: parsed.query,
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "messages": records,
        }),
        taint_added,
    })
}

async fn preview_email_read(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: EmailReadArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let reader = mail_ctx
        .and_then(|m| m.mail_reader)
        .ok_or_else(|| RingError::new("mail_unavailable", "mail reader is unavailable"))?;

    let backend_id = ctx
        .schema_ctx
        .messages
        .get(&parsed.message)
        .map(|m| m.backend_id.clone())
        .ok_or_else(|| {
            RingError::invalid_input(format!("unknown message handle '{}'", parsed.message))
        })?;

    let msg = reader.read(&backend_id).await?;
    let raw_text = match msg.body_text.as_deref() {
        Some(t) if !t.trim().is_empty() => t.to_owned(),
        _ => msg
            .body_html
            .as_deref()
            .map(strip_html_to_text)
            .unwrap_or_default(),
    };

    let cap = parsed.max_chars.clamp(500, 6000);
    let total_chars = raw_text.chars().count();
    let truncated = total_chars > cap;
    let clipped: String = if truncated {
        raw_text.chars().take(cap).collect()
    } else {
        raw_text
    };
    let wrapped = wrap_evidence(&clipped);
    let from_bare = extract_bare_email_from_header(&msg.from).unwrap_or_else(|_| msg.from.clone());

    let taint_added = vec![Taint {
        level: TaintLevel::Content,
        source: TaintSource::Email,
        source_ref: from_bare.clone(),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "h": parsed.message,
            "from": from_bare,
            "to": msg.to,
            "cc": msg.cc,
            "subject": msg.subject,
            "date": msg.date,
            "body": wrapped,
            "attachments": msg.attachments,
            "truncated": truncated,
        }),
        taint_added,
    })
}

async fn preview_contacts_lookup(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    let parsed: ContactsLookupArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let limit = parsed.limit.clamp(1, 5);
    let matches = lookup_contacts(ctx.store, ctx.user_id, &parsed.query, limit)?;
    let mut records = Vec::with_capacity(matches.len());
    for m in matches {
        records.push(ctx.schema_ctx.register_contact(&m.contact));
    }
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "contacts": records,
        }),
        taint_added: Vec::new(),
    })
}

fn resolve_recipient_item(raw: &str, schema_ctx: &SchemaCtx) -> String {
    if let Some(rec) = schema_ctx.contacts.get(raw) {
        rec.email.clone()
    } else {
        raw.to_owned()
    }
}

fn resolve_draft_attachment(
    spec: &str,
    ctx: &ToolRunCtx<'_>,
    mail_ctx: &MailToolCtx<'_>,
) -> RingResult<DraftAttachmentCheck> {
    if let Some(art_id) = spec.strip_prefix("artifact:/") {
        let registry = mail_ctx.artifacts.ok_or_else(|| {
            RingError::invalid_input("artifact registry unavailable for attachment resolution")
        })?;
        let loaded = registry
            .get_bytes(art_id)
            .map_err(RingError::from)?
            .ok_or_else(|| {
                RingError::invalid_input(format!("unknown artifact attachment '{spec}'"))
            })?;
        let rel = loaded
            .metadata
            .path
            .strip_prefix("artifacts/")
            .unwrap_or(loaded.metadata.path.as_str());
        let abs = registry.artifacts_dir().join(rel);
        let name = abs
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact.bin")
            .to_owned();
        let sha256 = hex::encode(Sha256::digest(&loaded.bytes));
        let source_allowed = mail_ctx.run_artifacts.iter().any(|id| id == art_id);
        return Ok(DraftAttachmentCheck {
            meta: EmailAttachmentMeta {
                name,
                abs_path: abs.to_string_lossy().into_owned(),
                size: loaded.bytes.len() as u64,
                sha256,
                source: spec.to_owned(),
            },
            source_allowed,
        });
    }

    let vp = if let Some(rec) = ctx.schema_ctx.handles.get(spec) {
        rec.path.clone()
    } else {
        ctx.roots.parse(spec)?
    };
    let abs = ctx.roots.resolve_read(&vp)?;
    let meta_fs = std::fs::metadata(&abs)
        .map_err(|e| RingError::io(format!("failed reading attachment '{}': {e}", vp.as_str())))?;
    if meta_fs.is_dir() {
        return Err(RingError::invalid_input(format!(
            "attachment '{}' is a directory",
            vp.as_str()
        )));
    }
    let name = abs
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_owned();
    let sha256 = sha256_file(&abs)?;

    let vp_str = vp.as_str();
    let is_user_attached = mail_ctx
        .user_attachments
        .iter()
        .any(|ua| ua == spec || ua == vp_str);
    let in_pinned_source = !ctx.pins.source_root.is_empty()
        && ctx
            .pins
            .source_root
            .iter()
            .any(|p| vpath_matches_pin(&vp, p));
    let in_pinned_dest = !ctx.pins.dest_root.is_empty()
        && ctx.pins.dest_root.iter().any(|p| vpath_matches_pin(&vp, p));
    let source_allowed = is_user_attached || in_pinned_source || in_pinned_dest;

    Ok(DraftAttachmentCheck {
        meta: EmailAttachmentMeta {
            name,
            abs_path: abs.to_string_lossy().into_owned(),
            size: meta_fs.len(),
            sha256,
            source: vp_str.to_owned(),
        },
        source_allowed,
    })
}

async fn preview_email_draft(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: EmailDraftArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let mctx = mail_ctx
        .ok_or_else(|| RingError::new("mail_unavailable", "ring mail context unavailable"))?;
    if !mctx.mail_config.enabled {
        return Err(RingError::new("mail_unavailable", "ring mail is disabled"));
    }
    if parsed.to.is_empty() {
        return Err(RingError::invalid_input(
            "'to' must have at least 1 recipient",
        ));
    }

    let to: Vec<String> = parsed
        .to
        .iter()
        .map(|s| resolve_recipient_item(s, ctx.schema_ctx))
        .collect();
    let cc: Vec<String> = parsed
        .cc
        .iter()
        .map(|s| resolve_recipient_item(s, ctx.schema_ctx))
        .collect();

    let subject = substitute_facts(&parsed.subject, mctx.facts)?;
    let body = substitute_facts(&parsed.body, mctx.facts)?;

    let mut att_checks = Vec::with_capacity(parsed.attachments.len());
    for att_spec in &parsed.attachments {
        att_checks.push(resolve_draft_attachment(att_spec, ctx, mctx)?);
    }

    let verifier_text = format!("{subject}\n{body}");
    let verifier = check_numerals(&verifier_text, mctx.evidence);

    let check_input = DraftCheckInput {
        from: mctx.mail_config.from_address.clone(),
        to: to.clone(),
        cc: cc.clone(),
        subject: subject.clone(),
        body: body.clone(),
        attachments: att_checks.clone(),
        verifier: verifier.clone(),
    };
    let policy = MailPolicy::check(&check_input, ctx.pins, mctx.mail_config)?;

    let draft_id = DraftId::new().0;
    let status = if policy.ok {
        DraftStatus::Draft
    } else {
        DraftStatus::Blocked
    };
    let att_metas: Vec<EmailAttachmentMeta> = att_checks.into_iter().map(|a| a.meta).collect();
    let row = DraftRow {
        draft_id: draft_id.clone(),
        run_id: ctx.run_id.to_owned(),
        user_id: ctx.user_id.to_owned(),
        to: to.clone(),
        cc: cc.clone(),
        subject: subject.clone(),
        body: body.clone(),
        attachments: att_metas.clone(),
        in_reply_to: parsed.in_reply_to.clone(),
        status,
        created_at: now_utc_rfc3339(),
        send_after: None,
        sent_at: None,
        message_id: None,
    };
    ctx.store.insert_draft(&row)?;
    ctx.schema_ctx.drafts.push(draft_id.clone());

    let preview_json = build_email_preview(
        &draft_id,
        &mctx.mail_config.from_address,
        &to,
        &cc,
        &subject,
        &body,
        &att_metas,
        &policy,
        &verifier,
        mctx.mail_config.send_delay_secs,
    );

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": policy.ok,
            "draft": draft_id,
            "policy": {
                "ok": policy.ok,
                "violations": policy.violations,
            },
            "verifier": verifier,
            "preview": preview_json,
        }),
        taint_added: Vec::new(),
    })
}

async fn preview_email_send(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: EmailSendArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let mctx = mail_ctx
        .ok_or_else(|| RingError::new("mail_unavailable", "ring mail context unavailable"))?;
    if !mctx.mail_config.enabled {
        return Err(RingError::new("mail_unavailable", "ring mail is disabled"));
    }
    let transport = mctx
        .mail_transport
        .ok_or_else(|| RingError::new("mail_unavailable", "mail transport is unavailable"))?;
    transport.check_credentials()?;

    let draft = ctx
        .store
        .get_draft(&parsed.draft)?
        .ok_or_else(|| RingError::invalid_input(format!("unknown draft '{}'", parsed.draft)))?;
    if draft.user_id != ctx.user_id {
        return Err(RingError::policy_denied("draft belongs to another user"));
    }
    if draft.status == DraftStatus::Blocked {
        return Err(RingError::new(
            "mail_policy",
            format!("draft '{}' is blocked by mail policy", draft.draft_id),
        ));
    }
    if draft.status != DraftStatus::Draft {
        return Err(RingError::invalid_input(format!(
            "draft '{}' has status '{}' and cannot be sent",
            draft.draft_id,
            draft.status.as_str()
        )));
    }

    let verifier = check_numerals(&format!("{}\n{}", draft.subject, draft.body), mctx.evidence);
    let att_checks: Vec<DraftAttachmentCheck> = draft
        .attachments
        .iter()
        .map(|meta| DraftAttachmentCheck {
            meta: meta.clone(),
            source_allowed: true,
        })
        .collect();
    let check_input = DraftCheckInput {
        from: mctx.mail_config.from_address.clone(),
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        subject: draft.subject.clone(),
        body: draft.body.clone(),
        attachments: att_checks,
        verifier: verifier.clone(),
    };
    let policy = MailPolicy::check(&check_input, ctx.pins, mctx.mail_config)?;
    if !policy.ok {
        ctx.store.update_draft_content_and_status(
            &draft.draft_id,
            &draft.subject,
            &draft.body,
            DraftStatus::Blocked,
        )?;
        return Err(RingError::new(
            "mail_policy",
            format!(
                "draft '{}' failed policy re-check: {}",
                draft.draft_id,
                policy.violations.join(", ")
            ),
        ));
    }

    let preview_json = build_email_preview(
        &draft.draft_id,
        &mctx.mail_config.from_address,
        &draft.to,
        &draft.cc,
        &draft.subject,
        &draft.body,
        &draft.attachments,
        &policy,
        &verifier,
        mctx.mail_config.send_delay_secs,
    );

    Ok(PreviewOutcome::Approval {
        preview: preview_json,
        prepared: Box::new(PreparedAction::EmailSend {
            draft_id: draft.draft_id,
        }),
    })
}

pub fn recheck_and_prepare_edited_draft(
    draft: &DraftRow,
    edits: &crate::ring::types::EmailEdits,
    facts: &BTreeMap<String, String>,
    evidence: &str,
) -> RingResult<(
    String,
    String,
    VerifierReport,
    crate::ring::mail::MailPolicyReport,
)> {
    let raw_subj = edits.subject.as_deref().unwrap_or(&draft.subject);
    let raw_body = edits.body.as_deref().unwrap_or(&draft.body);
    let new_subj = substitute_facts(raw_subj, facts)?;
    let new_body = substitute_facts(raw_body, facts)?;
    let verifier = check_numerals(&format!("{new_subj}\n{new_body}"), evidence);
    let policy = MailPolicy::recheck_edited_text(&new_subj, &new_body, &verifier)?;
    Ok((new_subj, new_body, verifier, policy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadDocumentArgs {
    file: FileRef,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    max_chars: Option<usize>,
}

async fn preview_read_document(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: ReadDocumentArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document extractor context unavailable"))?;
    let extractor = dctx
        .extractor
        .ok_or_else(|| RingError::new("unavailable", "document extractor is not configured"))?;

    let (_, vp) = resolve_file_ref(&parsed.file, ctx)?;
    let name = vp.file_name().unwrap_or(vp.as_str()).to_owned();
    let bytes = ctx.host.read(&vp, READ_DOCUMENT_MAX_BYTES).await?;
    let extracted = extractor
        .extract_for_agent(bytes, &name, dctx.allow_vision)
        .await?;

    let page_count = extracted.pages.len();
    let selected_raw = match parsed.page {
        Some(p) => {
            if p == 0 || p > page_count {
                return Err(RingError::invalid_input(format!(
                    "requested page {p} out of range (1..={page_count})"
                )));
            }
            extracted.pages[p - 1].clone()
        }
        None => extracted.pages.join("\n\n"),
    };

    let cap = parsed
        .max_chars
        .unwrap_or(READ_DOCUMENT_DEFAULT_CHARS)
        .clamp(500, 6000);
    let total_chars = selected_raw.chars().count();
    let clipped: String = if total_chars > cap {
        selected_raw.chars().take(cap).collect()
    } else {
        selected_raw
    };
    let truncated = extracted.truncated || total_chars > cap;
    let wrapped = wrap_evidence(&clipped);

    let taint_added = vec![Taint {
        level: TaintLevel::Content,
        source: TaintSource::File,
        source_ref: vp.as_str().to_owned(),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "file": vp.as_str(),
            "kind": extracted.kind,
            "pages": page_count,
            "text": wrapped,
            "truncated": truncated,
            "requires_review": extracted.requires_review,
        }),
        taint_added,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotifyUserArgs {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default = "default_notify_level")]
    level: String,
}

fn default_notify_level() -> String {
    "info".to_owned()
}

async fn preview_notify_user(args: Value) -> RingResult<PreviewOutcome> {
    let parsed: NotifyUserArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let title = parsed.title.trim();
    if title.is_empty() || title.chars().count() > 60 {
        return Err(RingError::invalid_input(
            "notify_user title must be 1..=60 chars",
        ));
    }
    if parsed.body.chars().count() > 200 {
        return Err(RingError::invalid_input(
            "notify_user body exceeds 200 chars",
        ));
    }
    if !matches!(parsed.level.as_str(), "info" | "success" | "warning") {
        return Err(RingError::invalid_input(format!(
            "invalid notify_user level '{}'",
            parsed.level
        )));
    }
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "title": title,
            "body": parsed.body,
            "level": parsed.level,
        }),
        taint_added: Vec::new(),
    })
}

async fn preview_reused_tool(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let deps = doc_ctx
        .and_then(|d| d.tool_deps)
        .ok_or_else(|| RingError::new("unavailable", "daemon tool dependencies unavailable"))?;

    let call = ToolCall {
        id: format!("ring_{name}_{}", &ctx.step_id),
        name: name.to_owned(),
        arguments: args.clone(),
    };
    let res = execute_tool_call_with_evidence(deps, &call, None)
        .await
        .map_err(RingError::from)?;

    let raw_trimmed = res
        .output
        .trim()
        .strip_prefix(EVIDENCE_PREFIX)
        .and_then(|s| s.strip_suffix(EVIDENCE_SUFFIX))
        .unwrap_or(res.output.trim())
        .trim();

    let mut value = serde_json::from_str::<Value>(raw_trimmed)
        .unwrap_or_else(|_| json!({ "ok": res.ok, "text": res.output }));
    if let Some(obj) = value.as_object_mut() {
        obj.entry("ok".to_owned()).or_insert(Value::Bool(res.ok));
        if !res.artifacts.is_empty() {
            let arts = serde_json::to_value(&res.artifacts).unwrap_or_else(|_| json!([]));
            obj.insert("created_artifacts".into(), arts);
        }
    }

    let taint_added = if name == "kb_search" {
        let q = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("kb")
            .to_owned();
        vec![Taint {
            level: TaintLevel::Content,
            source: TaintSource::Kb,
            source_ref: q,
            step_id: ctx.step_id.to_owned(),
        }]
    } else {
        Vec::new()
    };

    Ok(PreviewOutcome::Result { value, taint_added })
}
