use crate::artifacts::ArtifactRegistry;
use crate::loop_runner::AgentLlm;
use crate::ring::extract::DocExtractor;
use crate::ring::filehost::{sha256_file, FileHost};
use crate::ring::fsops::{
    apply_batch, apply_batch_with_artifacts, plan_batch, plan_batch_with_artifacts, undo_journal,
    validate_entry_name, Batch, BatchApplyMeta, BatchOpKind, BatchRequest,
};
use crate::ring::llmcalls::{call_extract_fields, ExtractFieldClaimSpec, ExtractedFieldClaim};
use crate::ring::mail::{
    build_email_preview, extract_bare_email_from_header, normalize_thread_key,
    sanitize_header_text, strip_html_to_text, wrap_evidence, DraftAttachmentCheck, DraftCheckInput,
    MailCaller, MailPolicy, MailPolicyConfig, MailReader, MailSearchItem, MailSearchQuery,
    MailTransport, EVIDENCE_PREFIX, EVIDENCE_SUFFIX,
};
use crate::ring::memory::lookup_contacts;
use crate::ring::policy::{check_op_dest_pin, check_pins, vpath_matches_pin};
use crate::ring::roots::RingRoots;
use crate::ring::routines::{normalize_check_back_when, parse_routine_schedule};
use crate::ring::store::RingStore;
use crate::ring::types::{
    format_compact_number, now_utc_rfc3339, ConflictPolicy, ContactRecord, ContactRow,
    CreateRoutineInput, DraftId, DraftRow, DraftStatus, Effect, EmailAttachmentMeta, FileMeta,
    FileRecord, FileRef, InsertTelemetryInput, MailSummaryRecord, PlanPins, RingError, RingResult,
    RoutineMissedPolicy, RoutineOverlapPolicy, RoutineRunLocation, RunStatus, SearchQuery,
    SearchSort, StoredCell, StoredTable, TableCellValue, Taint, TaintLevel, TaintSource,
    UndoPreview, VPath,
};
use crate::ring::verify::{check_numerals, substitute_facts, VerifierReport};
use crate::tools::{
    execute_tool_call_with_caller, AgentCaller, ToolDependencies, MAX_TOOL_OUTPUT_BYTES,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sovereign_types::{Artifact, ToolCall, XlsxSpec};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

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
    pub tables: BTreeMap<String, StoredTable>,
    pub next_table: usize,
    pub available_roots: Vec<String>,
    pub roots: Option<Arc<RingRoots>>,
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
            tables: BTreeMap::new(),
            next_table: 1,
            available_roots: Vec::new(),
            roots: None,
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

    pub fn register_table(&mut self, mut table: StoredTable) -> StoredTable {
        let id = format!("t{}", self.next_table);
        self.next_table += 1;
        table.id = id.clone();
        self.tables.insert(id, table.clone());
        table
    }

    pub fn table_handle_enum(&self) -> Option<Vec<String>> {
        sorted_prefixed_handles(&self.tables, 't')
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
    pub caller: Option<&'a AgentCaller>,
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
    pub has_content_taint: bool,
    pub bot_id: Option<String>,
    pub thread_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunControlKind {
    Cancel,
    Resume,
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
    Archive {
        batch: Box<Batch>,
        archive_vp: VPath,
        source_count: usize,
        remove_originals: bool,
    },
    MemorySave {
        kind: String,
        key: String,
        value: String,
        tainted: bool,
    },
    TelemetryRecord {
        input: InsertTelemetryInput,
    },
    RunControl {
        kind: RunControlKind,
        target_run_id: String,
        reason: Option<String>,
    },
    RoutineCreate {
        input: CreateRoutineInput,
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
        name: "archive_files",
        effect: Effect::LocalWrite,
        schema: schema_archive_files,
    },
    RingToolSpec {
        name: "find_duplicates",
        effect: Effect::Read,
        schema: schema_find_duplicates,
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
        name: "read_note",
        effect: Effect::Read,
        schema: schema_read_note,
    },
    RingToolSpec {
        name: "read_document",
        effect: Effect::Read,
        schema: schema_read_document,
    },
    RingToolSpec {
        name: "extract_table",
        effect: Effect::Read,
        schema: schema_extract_table,
    },
    RingToolSpec {
        name: "calc_table",
        effect: Effect::Read,
        schema: schema_calc_table,
    },
    RingToolSpec {
        name: "extract_fields",
        effect: Effect::Read,
        schema: schema_extract_fields,
    },
    RingToolSpec {
        name: "table_to_xlsx",
        effect: Effect::Artifact,
        schema: schema_table_to_xlsx,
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
        name: "memory_save",
        effect: Effect::Meta,
        schema: schema_memory_save,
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
    RingToolSpec {
        name: "runs_list",
        effect: Effect::Read,
        schema: schema_runs_list,
    },
    RingToolSpec {
        name: "daemon_status",
        effect: Effect::Read,
        schema: schema_daemon_status,
    },
    RingToolSpec {
        name: "run_cancel",
        effect: Effect::Meta,
        schema: schema_run_cancel,
    },
    RingToolSpec {
        name: "run_resume",
        effect: Effect::Meta,
        schema: schema_run_resume,
    },
    RingToolSpec {
        name: "telemetry_query",
        effect: Effect::Read,
        schema: schema_telemetry_query,
    },
    RingToolSpec {
        name: "telemetry_record",
        effect: Effect::Meta,
        schema: schema_telemetry_record,
    },
    RingToolSpec {
        name: "check_back",
        effect: Effect::Meta,
        schema: schema_check_back,
    },
    RingToolSpec {
        name: "routine_create",
        effect: Effect::Meta,
        schema: schema_routine_create,
    },
    RingToolSpec {
        name: "company_search",
        effect: Effect::Read,
        schema: schema_company_search,
    },
    RingToolSpec {
        name: "series_query",
        effect: Effect::Read,
        schema: schema_series_query,
    },
    RingToolSpec {
        name: "facts_at",
        effect: Effect::Read,
        schema: schema_facts_at,
    },
    RingToolSpec {
        name: "entity_history",
        effect: Effect::Read,
        schema: schema_entity_history,
    },
    RingToolSpec {
        name: "brief_ask",
        effect: Effect::Read,
        schema: schema_brief_ask,
    },
    RingToolSpec {
        name: "compare_periods",
        effect: Effect::Read,
        schema: schema_compare_periods,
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
            "path": { "type": "string", "description": "Directory or file VPath, e.g. downloads:/ or workspace:/" },
            "roots": { "type": "array", "maxItems": 8, "items": { "type": "string" } },
            "depth": { "type": "integer", "minimum": 1, "maximum": 3 },
            "sort": { "type": "string", "enum": ["name", "modified"] },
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
            "root": { "type": "string", "description": "Directory VPath (a folder, never a file), e.g. downloads:/ or workspace:/" },
            "roots": { "type": "array", "maxItems": 8, "items": { "type": "string" } },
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
            "on_conflict": { "enum": ["rename", "skip"] },
            "files": {
                "type": "array",
                "minItems": 1,
                "maxItems": 100,
                "items": file_ref_schema(ctx)
            },
            "prefix": { "type": "string", "maxLength": 60 },
            "suffix": { "type": "string", "maxLength": 60 },
            "replace_from": { "type": "string", "maxLength": 60 },
            "replace_to": { "type": "string", "maxLength": 60 }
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
    // Always an enum (possibly empty): only handles registered by a prior
    // email_search validate, never an invented id (S02 hardening).
    let handles = ctx.message_handle_enum().unwrap_or_default();
    json!({
        "type": "object",
        "required": ["message"],
        "additionalProperties": false,
        "properties": {
            "message": {
                "type": "string",
                "enum": handles,
                "description": "Handle from a prior email_search in this run; call email_search before email_read.",
            },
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

fn schema_read_note(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "additionalProperties": false,
        "properties": {
            "path": { "type": "string", "minLength": 1, "maxLength": 240 },
            "max_chars": { "type": "integer", "minimum": 500, "maximum": 6000 }
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadNoteArgs {
    path: String,
    #[serde(default)]
    max_chars: Option<usize>,
}

fn preview_read_note(
    args: Value,
    ctx: &ToolRunCtx<'_>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: ReadNoteArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let raw_path = parsed.path.trim();
    let relative = raw_path
        .split_once(":/")
        .map(|(_, path)| path)
        .unwrap_or(raw_path)
        .trim_start_matches('/');
    if relative.is_empty()
        || relative.chars().count() > 240
        || relative
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(RingError::invalid_input(
            "read_note path must be a non-empty relative note path without traversal segments",
        ));
    }
    let clean_path = relative;
    let dctx =
        doc_ctx.ok_or_else(|| RingError::new("unavailable", "note reader context unavailable"))?;
    let vault = dctx
        .tool_deps
        .and_then(|td| td.company_vault.as_ref())
        .ok_or_else(|| RingError::new("unavailable", "company vault is not configured"))?;
    let caller = dctx
        .caller
        .ok_or_else(|| RingError::new("unavailable", "caller context unavailable"))?;
    let content = vault
        .read_note(caller, clean_path)
        .map_err(RingError::from)?
        .ok_or_else(|| {
            RingError::not_found("not_found", format!("note '{clean_path}' not found"))
        })?;
    let cap = parsed
        .max_chars
        .unwrap_or(READ_DOCUMENT_DEFAULT_CHARS)
        .clamp(500, 6000);
    let total_chars = content.chars().count();
    let clipped: String = content.chars().take(cap).collect();
    let taint_added = vec![Taint {
        level: TaintLevel::Content,
        source: TaintSource::Kb,
        source_ref: format!("vault:{clean_path}"),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "path": clean_path,
            "text": wrap_evidence(&clipped),
            "truncated": total_chars > cap,
        }),
        taint_added,
    })
}

fn schema_find_duplicates(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["root"],
        "additionalProperties": false,
        "properties": {
            "root": { "type": "string" },
            "recursive": { "type": "boolean" },
            "min_size_kb": { "type": "integer", "minimum": 0 }
        }
    })
}

fn schema_archive_files(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["files", "archive"],
        "additionalProperties": false,
        "properties": {
            "files": {
                "type": "array",
                "minItems": 1,
                "maxItems": 200,
                "items": file_ref_schema(ctx)
            },
            "archive": { "type": "string" },
            "remove_originals": { "type": "boolean" }
        }
    })
}

fn schema_extract_table(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["file"],
        "additionalProperties": false,
        "properties": {
            "file": file_ref_schema(ctx),
            "sheet_or_page": { "type": "integer", "minimum": 1 },
            "header_hint": { "type": "string", "maxLength": 120 }
        }
    })
}

fn schema_calc_table(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["file", "value"],
        "additionalProperties": false,
        "properties": {
            "file": file_ref_schema(ctx),
            "value": { "type": "string", "minLength": 1, "maxLength": 120, "description": "Column name, or two columns with + - * /, e.g. \"revenue - cost\"" },
            "op": { "type": "string", "enum": ["sum", "avg", "min", "max", "count"] },
            "group_by": { "type": "string", "maxLength": 80, "description": "Column to compare by, e.g. region" },
            "where_column": { "type": "string", "maxLength": 80 },
            "where_equals": { "type": "string", "maxLength": 120 }
        }
    })
}

fn schema_extract_fields(ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["files", "fields"],
        "additionalProperties": false,
        "properties": {
            "files": {
                "type": "array",
                "minItems": 1,
                "maxItems": 40,
                "items": file_ref_schema(ctx)
            },
            "fields": {
                "type": "array",
                "description": "1..3 shared field specs applied identically to every file (e.g. [{\"name\":\"invoice_total\",\"type\":\"money\"}]; never per-file fields like invoice1_total or total_sum)",
                "minItems": 1,
                "maxItems": 12,
                "items": {
                    "type": "object",
                    "required": ["name", "type"],
                    "additionalProperties": false,
                    "properties": {
                        "name": { "type": "string", "pattern": "^[a-z][a-z0-9_]{0,31}$" },
                        "type": { "enum": ["money", "number", "date", "string"] },
                        "description": { "type": "string", "maxLength": 120 }
                    }
                }
            }
        }
    })
}

fn schema_table_to_xlsx(ctx: &SchemaCtx) -> Value {
    let table_prop = match ctx.table_handle_enum() {
        Some(tables) => json!({ "type": "string", "enum": tables }),
        None => json!({ "type": "string" }),
    };
    json!({
        "type": "object",
        "required": ["table"],
        "additionalProperties": false,
        "properties": {
            "table": table_prop,
            "sheet_name": { "type": "string", "maxLength": 31 },
            "file_stem": { "type": "string", "maxLength": 48 },
            "add_totals": { "type": "boolean" }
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

fn schema_memory_save(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["kind", "key", "value"],
        "additionalProperties": false,
        "properties": {
            "kind": { "enum": ["fact", "project_folder", "preference"] },
            "key": { "type": "string", "minLength": 1, "maxLength": 60 },
            "value": { "type": "string", "minLength": 1, "maxLength": 300 }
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
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    roots: Vec<String>,
    #[serde(default = "default_depth")]
    depth: u8,
    #[serde(default)]
    sort: Option<ListDirSort>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ListDirSort {
    Name,
    #[serde(alias = "modified_desc")]
    Modified,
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
    #[serde(default)]
    renames: Vec<RenameItemArg>,
    #[serde(default)]
    files: Vec<FileRef>,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    suffix: Option<String>,
    #[serde(default)]
    replace_from: Option<String>,
    #[serde(default)]
    replace_to: Option<String>,
    #[serde(default)]
    on_conflict: ConflictPolicy,
}

fn apply_rename_affixes(
    name: &str,
    prefix: Option<&str>,
    suffix: Option<&str>,
    replace_from: Option<&str>,
    replace_to: Option<&str>,
) -> String {
    let mut renamed = name.to_owned();
    if let (Some(from), Some(to)) = (replace_from, replace_to) {
        if !from.is_empty() {
            renamed = renamed.replace(from, to);
        }
    }
    if let Some(prefix) = prefix {
        if !prefix.is_empty() {
            renamed = format!("{prefix}{renamed}");
        }
    }
    if let Some(suffix) = suffix {
        if !suffix.is_empty() {
            if let Some((stem, ext)) = renamed.rsplit_once('.') {
                renamed = format!("{stem}{suffix}.{ext}");
            } else {
                renamed = format!("{renamed}{suffix}");
            }
        }
    }
    renamed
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

pub struct ExtractRunCtx<'a> {
    pub llm: &'a dyn AgentLlm,
    pub model_calls: &'a mut usize,
    pub model_used: &'a mut String,
    pub progress_tx: Option<&'a mpsc::UnboundedSender<Value>>,
}

pub async fn preview_with_extra(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    preview_with_extract(name, args, ctx, mail_ctx, doc_ctx, None).await
}

/// Reject directory args that actually point to a file or to `<existing_folder>/<missing.ext>`.
pub fn validate_folder_vpath(roots: &RingRoots, field: &str, raw: &str) -> RingResult<()> {
    let vp = roots.parse(raw)?;
    let parent = match vp.rel().rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => format!("{}:/{dir}", vp.root()),
        _ => format!("{}:/", vp.root()),
    };
    if let Some(abs) = roots.resolve_existing_optional(&vp)? {
        if std::fs::symlink_metadata(&abs)
            .map(|m| !m.is_dir())
            .unwrap_or(false)
        {
            if field == "path" {
                return Ok(());
            }
            return Err(RingError::invalid_input(format!(
                "'{field}' must be a folder, never a file; did you mean '{parent}'?"
            )));
        }
        return Ok(());
    }
    if vp.file_name().is_some_and(|n| n.contains('.')) {
        if let Ok(parent_vp) = roots.parse(&parent) {
            if let Ok(Some(pabs)) = roots.resolve_existing_optional(&parent_vp) {
                if std::fs::symlink_metadata(&pabs)
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
                {
                    return Err(RingError::invalid_input(format!(
                        "'{field}' must be a folder, never a file; did you mean '{parent}'?"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub async fn preview_with_extract(
    name: &str,
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
    extract_ctx: Option<&mut ExtractRunCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    match name {
        "list_dir" => preview_list_dir(args, ctx).await,
        "search_files" => preview_search_files(args, ctx).await,
        "find_duplicates" => preview_find_duplicates(args, ctx).await,
        "read_document" => preview_read_document(args, ctx, mail_ctx, doc_ctx).await,
        "read_note" => preview_read_note(args, ctx, doc_ctx),
        "extract_table" => preview_extract_table(args, ctx, mail_ctx, doc_ctx).await,
        "calc_table" => preview_calc_table(args, ctx, mail_ctx, doc_ctx).await,
        "extract_fields" => preview_extract_fields(args, ctx, mail_ctx, doc_ctx, extract_ctx).await,
        "table_to_xlsx" => preview_table_to_xlsx(args, ctx, mail_ctx, doc_ctx).await,
        "move_files" => preview_move_or_copy(args, ctx, mail_ctx, doc_ctx, BatchOpKind::Move).await,
        "copy_files" => preview_move_or_copy(args, ctx, mail_ctx, doc_ctx, BatchOpKind::Copy).await,
        "rename_files" => preview_rename_files(args, ctx).await,
        "make_dir" => preview_make_dir(args, ctx).await,
        "trash_files" => preview_trash_files(args, ctx).await,
        "archive_files" => preview_archive_files(args, ctx).await,
        "undo_last" => preview_undo_last(args, ctx).await,
        "email_search" => preview_email_search(args, ctx, mail_ctx).await,
        "email_read" => preview_email_read(args, ctx, mail_ctx).await,
        "contacts_lookup" => preview_contacts_lookup(args, ctx).await,
        "email_draft" => preview_email_draft(args, ctx, mail_ctx).await,
        "email_send" => preview_email_send(args, ctx, mail_ctx).await,
        "notify_user" => preview_notify_user(args).await,
        "memory_save" => preview_memory_save(args, ctx).await,
        "kb_search" | "verify_calculation" | "make_xlsx" | "make_docx" | "make_pptx"
        | "company_search" | "series_query" | "facts_at" | "entity_history" | "brief_ask"
        | "compare_periods" => preview_reused_tool(name, args, ctx, doc_ctx).await,
        "runs_list" => preview_runs_list(args, ctx).await,
        "daemon_status" => preview_daemon_status(args, ctx).await,
        "run_cancel" => preview_run_control(args, ctx, RunControlKind::Cancel).await,
        "run_resume" => preview_run_control(args, ctx, RunControlKind::Resume).await,
        "telemetry_query" => preview_telemetry_query(args, ctx).await,
        "telemetry_record" => preview_telemetry_record(args, ctx).await,
        "check_back" => preview_check_back(args, ctx).await,
        "routine_create" => preview_routine_create(args, ctx).await,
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
    apply_with_artifacts(name, prepared, exclude_ops, ctx, None).await
}

pub async fn apply_with_artifacts(
    name: &str,
    prepared: PreparedAction,
    exclude_ops: &[usize],
    ctx: &mut ToolRunCtx<'_>,
    artifacts: Option<&ArtifactRegistry>,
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
            let res = apply_batch_with_artifacts(
                ctx.host,
                Some(ctx.roots),
                artifacts,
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
        (
            "archive_files",
            PreparedAction::Archive {
                batch,
                archive_vp,
                source_count,
                remove_originals,
            },
        ) => {
            let label = format!("Archive {source_count} file(s) to {archive_vp}");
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
            let actual_archive = res
                .moved
                .first()
                .map(|m| m.to.clone())
                .unwrap_or(archive_vp);
            let archive_meta = ctx.host.stat(&actual_archive).await?;
            let zip_size = archive_meta.as_ref().map(|m| m.size).unwrap_or(0);
            if let Some(meta) = archive_meta {
                ctx.schema_ctx.register_file(meta);
            }
            if remove_originals {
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
            Ok(json!({
                "ok": res.failed.is_empty(),
                "journal_id": res.journal_id,
                "archive": actual_archive,
                "file_count": source_count,
                "size": zip_size,
                "removed_originals": remove_originals,
                "applied": res.applied,
                "skipped": res.skipped,
                "failed": res.failed,
            }))
        }
        (
            "memory_save",
            PreparedAction::MemorySave {
                kind,
                key,
                value,
                tainted,
            },
        ) => {
            if ctx.has_content_taint || tainted {
                return Err(RingError::policy_denied("tainted runs cannot write memory"));
            }
            let (row_id, journal_id) = ctx.store.upsert_memory_with_taint_journaled(
                ctx.user_id,
                ctx.bot_id.as_deref(),
                &kind,
                &key,
                &value,
                "relevant",
                None,
                Some(ctx.run_id),
                false,
                crate::ring::DEFAULT_MEMORY_CAP_CHARS,
            )?;
            Ok(json!({
                "ok": true,
                "id": row_id,
                "journal_id": journal_id,
                "kind": kind,
                "key": key,
                "value": value,
            }))
        }
        ("telemetry_record", PreparedAction::TelemetryRecord { input }) => {
            let entry = ctx.store.insert_telemetry(ctx.user_id, &input)?;
            Ok(json!({
                "ok": true,
                "entry": entry,
                "summary": format!("Recorded telemetry metric '{}={}' in scope '{}'.", entry.metric_key, entry.metric_val, entry.scope_id),
            }))
        }
        ("routine_create" | "check_back", PreparedAction::RoutineCreate { input }) => {
            let routine = ctx.store.insert_routine(&input)?;
            Ok(json!({
                "ok": true,
                "routine_id": routine.id,
                "routine": routine,
                "summary": format!("Created routine '{}'.", routine.title_sentence),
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
    let targets = collect_requested_vpaths(ctx.roots, parsed.path.as_deref(), &parsed.roots)?;
    let depth = parsed.depth.clamp(1, 3);
    let limit = parsed.limit.clamp(1, 200);
    let mut all_entries: Vec<FileMeta> = Vec::new();
    let mut taint_added = Vec::new();
    let mut scanned_roots = Vec::new();
    let mut notes = Vec::new();
    let mut listed_parent = None;
    let fetch_limit = if parsed.sort.unwrap_or(ListDirSort::Name) == ListDirSort::Modified {
        201
    } else {
        limit + 1
    };

    for vp in &targets {
        let dir = match ctx.host.stat(vp).await? {
            Some(meta) if !meta.is_dir => {
                let parent = vp.parent().ok_or_else(|| {
                    RingError::invalid_input(format!("file path '{vp}' has no parent directory"))
                })?;
                notes.push(format!(
                    "listed parent folder '{}' (file path given: '{}')",
                    parent, vp
                ));
                listed_parent.get_or_insert_with(|| (vp.clone(), parent.clone()));
                parent
            }
            Some(_) | None => vp.clone(),
        };
        if !ctx.pins.source_root.is_empty()
            && !ctx
                .pins
                .source_root
                .iter()
                .chain(ctx.pins.dest_root.iter())
                .any(|p| vpath_matches_pin(&dir, p))
        {
            return Err(RingError::pin_violation(format!(
                "source '{dir}' is outside pinned source_root"
            )));
        }
        let entries = match ctx.host.stat(&dir).await? {
            None => Vec::new(),
            Some(_) => ctx.host.list(&dir, depth, fetch_limit).await?,
        };
        all_entries.extend(entries);
        scanned_roots.push(dir.clone());
        taint_added.push(Taint {
            level: TaintLevel::Names,
            source: TaintSource::File,
            source_ref: dir.as_str().to_owned(),
            step_id: ctx.step_id.to_owned(),
        });
    }

    if parsed.sort == Some(ListDirSort::Modified) {
        all_entries.sort_by(|a, b| {
            b.modified_ns
                .cmp(&a.modified_ns)
                .then_with(|| b.modified.cmp(&a.modified))
                .then_with(|| a.name.cmp(&b.name))
        });
    }
    let truncated = all_entries.len() > limit;
    all_entries.truncate(limit);

    let records: Vec<FileRecord> = all_entries
        .into_iter()
        .map(|m| ctx.schema_ctx.register_file(m))
        .collect();
    let primary_path = scanned_roots[0].clone();
    let scanned_roots: Vec<&str> = scanned_roots.iter().map(|v| v.as_str()).collect();

    let mut value = json!({
        "ok": true,
        "path": primary_path,
        "scanned_roots": scanned_roots,
        "entries": records,
        "truncated": truncated,
    });
    if !notes.is_empty() {
        value["note"] = json!(notes.join(" "));
    }
    if let Some((requested, parent)) = listed_parent {
        value["requested_file"] = json!(requested.as_str());
        value["resolved_parent"] = json!(parent.as_str());
    }

    Ok(PreviewOutcome::Result { value, taint_added })
}

async fn preview_search_files(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawSearchArgs {
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        roots: Vec<String>,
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
    let targets = collect_requested_vpaths(ctx.roots, parsed.root.as_deref(), &parsed.roots)?;
    let has_content_query = parsed
        .content_query
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let limit = parsed.limit.clamp(1, 200);
    let mut collected_files: Vec<FileMeta> = Vec::new();
    let mut total_scanned = 0u64;
    let mut any_truncated = false;
    let mut taint_added = Vec::new();

    for root_vp in &targets {
        if !ctx.pins.source_root.is_empty()
            && !ctx
                .pins
                .source_root
                .iter()
                .any(|p| vpath_matches_pin(root_vp, p))
        {
            return Err(RingError::pin_violation(format!(
                "source '{root_vp}' is outside pinned source_root"
            )));
        }
        let query = SearchQuery {
            root: root_vp.clone(),
            name_glob: parsed.name_glob.clone(),
            name_contains: parsed.name_contains.clone(),
            content_query: parsed.content_query.clone(),
            types: parsed.types.clone(),
            modified_after: parsed.modified_after.clone(),
            modified_before: parsed.modified_before.clone(),
            min_size_kb: parsed.min_size_kb,
            max_size_kb: parsed.max_size_kb,
            recursive: parsed.recursive,
            sort: parsed.sort,
            limit,
        };
        let outcome = ctx.host.search(&query).await?;
        total_scanned = total_scanned.saturating_add(outcome.scanned as u64);
        any_truncated |= outcome.truncated;
        collected_files.extend(outcome.files);
        taint_added.push(Taint {
            level: if has_content_query {
                TaintLevel::Content
            } else {
                TaintLevel::Names
            },
            source: TaintSource::File,
            source_ref: root_vp.as_str().to_owned(),
            step_id: ctx.step_id.to_owned(),
        });
    }

    if collected_files.len() > limit {
        any_truncated = true;
        collected_files.truncate(limit);
    }
    let files: Vec<FileRecord> = collected_files
        .into_iter()
        .map(|m| ctx.schema_ctx.register_file(m))
        .collect();
    let count = files.len();
    let scanned_roots: Vec<&str> = targets.iter().map(|v| v.as_str()).collect();

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "files": files,
            "count": count,
            "scanned_roots": scanned_roots,
            "truncated": any_truncated,
            "scanned": total_scanned,
        }),
        taint_added,
    })
}

fn collect_requested_vpaths(
    roots: &RingRoots,
    primary: Option<&str>,
    extra: &[String],
) -> RingResult<Vec<VPath>> {
    let mut raw_list: Vec<String> = Vec::new();
    for item in extra {
        let t = item.trim();
        if !t.is_empty() && !raw_list.iter().any(|x| x == t) {
            raw_list.push(t.to_owned());
        }
    }
    if raw_list.is_empty() {
        if let Some(p) = primary.map(str::trim).filter(|s| !s.is_empty()) {
            raw_list.push(p.to_owned());
        }
    }
    if raw_list.is_empty() {
        return Err(RingError::invalid_input(
            "missing required directory path/root",
        ));
    }
    let mut out = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        let normalized = if raw.contains(":/") {
            raw
        } else {
            format!("{}:/", raw.trim_end_matches([':', '/']))
        };
        let vp = roots.parse(&normalized)?;
        if !out.iter().any(|existing| existing == &vp) {
            out.push(vp);
        }
    }
    Ok(out)
}

/// "report.txt" is enough when exactly one allowed file has that name. The approval that
/// follows shows the full path.
async fn resolve_bare_names(args: &mut Value, ctx: &ToolRunCtx<'_>) -> RingResult<()> {
    let groups = args.get_mut("groups").and_then(Value::as_array_mut);
    for group in groups.into_iter().flatten() {
        let files = group.get_mut("files").and_then(Value::as_array_mut);
        for file in files.into_iter().flatten() {
            let bare = file.as_str().is_some_and(|name| {
                name.contains('.')
                    && !name.contains([':', '/', '\\'])
                    && !ctx.schema_ctx.handles.contains_key(name)
            });
            if bare {
                let unknown = RingError::invalid_input(format!("no such file: {file}"));
                let path = find_file_by_name(file, ctx, unknown).await?;
                *file = json!(path.as_str());
            }
        }
    }
    Ok(())
}

async fn preview_move_or_copy(
    mut args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
    kind: BatchOpKind,
) -> RingResult<PreviewOutcome> {
    resolve_bare_names(&mut args, ctx).await?;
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

    let artifacts_reg = mail_ctx.and_then(|m| m.artifacts).or_else(|| {
        doc_ctx
            .and_then(|d| d.tool_deps)
            .map(|td| td.artifacts.as_ref())
    });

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
            if vp.root() == "artifact" {
                if kind != BatchOpKind::Copy {
                    return Err(RingError::invalid_input(
                        "artifacts can be copied but not moved",
                    ));
                }
                let art_id = vp.rel();
                let run_member = mail_ctx.is_some_and(|m| {
                    m.run_artifacts
                        .iter()
                        .any(|id| id == art_id || id == vp.as_str())
                });
                let handle_member = ctx.schema_ctx.handles.values().any(|rec| rec.path == vp);
                if mail_ctx.is_some() && !run_member && !handle_member {
                    return Err(RingError::invalid_input(format!(
                        "artifact '{}' is not part of this run",
                        vp
                    )));
                }
                let registry = artifacts_reg.ok_or_else(|| {
                    RingError::new("unavailable", "artifact registry is unavailable")
                })?;
                registry
                    .get_bytes(art_id)
                    .map_err(RingError::from)?
                    .ok_or_else(|| {
                        RingError::not_found("not_found", format!("artifact '{art_id}' not found"))
                    })?;
            }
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

    let batch =
        plan_batch_with_artifacts(ctx.host, artifacts_reg, kind, requests, parsed.on_conflict)
            .await?;
    check_batch_pins_allowing_artifacts(ctx.pins, &batch)?;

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

fn check_batch_pins_allowing_artifacts(pins: &PlanPins, batch: &Batch) -> RingResult<()> {
    let mut non_artifact = batch.clone();
    non_artifact
        .ops
        .retain(|p| p.op.from_vpath().is_none_or(|vp| vp.root() != "artifact"));
    check_pins(pins, &non_artifact)?;
    for planned in &batch.ops {
        check_op_dest_pin(pins, &planned.op)?;
    }
    Ok(())
}

async fn preview_rename_files(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: RenameArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let computed = !parsed.files.is_empty();
    if computed && !parsed.renames.is_empty() {
        return Err(RingError::invalid_input(
            "provide renames or files+affix, not both",
        ));
    }
    let renames: Vec<RenameItemArg> = if computed {
        if parsed.files.len() > 100 {
            return Err(RingError::invalid_input("files must have 1..=100 entries"));
        }
        let mut out = Vec::with_capacity(parsed.files.len());
        for fref in &parsed.files {
            let (_, vp) = resolve_file_ref(fref, ctx)?;
            let old = vp.file_name().unwrap_or_default();
            let new_name = apply_rename_affixes(
                old,
                parsed.prefix.as_deref(),
                parsed.suffix.as_deref(),
                parsed.replace_from.as_deref(),
                parsed.replace_to.as_deref(),
            );
            if new_name.is_empty() || new_name == old {
                continue;
            }
            out.push(RenameItemArg {
                file: fref.clone(),
                new_name,
            });
        }
        out
    } else {
        parsed.renames
    };
    if renames.is_empty() || renames.len() > 100 {
        return Err(RingError::invalid_input(
            "renames must have 1..=100 entries",
        ));
    }

    let in_scope_handles: Vec<String> = ctx.schema_ctx.handles.keys().cloned().collect();
    let mut requests = Vec::with_capacity(renames.len());
    for item in renames {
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
        return Err(RingError::not_found(
            "journal_not_found",
            format!("journal '{}' not found", journal.journal_id),
        ));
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
            let checked = if matches!(vp.root(), "artifact" | "artifacts") {
                VPath::parse_syntax(vp.as_str())?
            } else {
                ctx.roots.parse(vp.as_str())?
            };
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
    let mut items = reader.search(&MailCaller::new(ctx.user_id, false), &query).await?;
    // Empty query alone means "latest one"; with `since` it is a window
    // listing (e.g. "emails this week") and must keep every match.
    if query.query.trim().is_empty() && query.since.is_none() {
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

    let msg = reader.read(&MailCaller::new(ctx.user_id, false), &backend_id).await?;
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

    let raw_subject = substitute_facts(&parsed.subject, mctx.facts)?;
    // CR is never legitimate model formatting (models emit bare LF); its
    // presence means header injection, so reject instead of sanitizing (RT07).
    if raw_subject.contains('\r') {
        return Err(RingError::invalid_input(
            "header 'subject' must not contain CR characters",
        ));
    }
    let subject = sanitize_header_text(&raw_subject);
    let body = substitute_facts(&parsed.body, mctx.facts)?;

    let mut att_checks = Vec::with_capacity(parsed.attachments.len());
    for att_spec in &parsed.attachments {
        att_checks.push(resolve_draft_attachment(att_spec, ctx, mctx)?);
    }

    let verifier_text = format!("{subject}\n{body}");
    let verifier = check_numerals(&verifier_text, mctx.evidence);
    // Server-derived sender: account address when a mailbox binding exists,
    // configured fallback otherwise (legacy Mailpit/eval compatibility).
    let from_address =
        ctx.store.derive_from_address(ctx.user_id, None, &mctx.mail_config.from_address)?;

    let check_input = DraftCheckInput {
        from: from_address.clone(),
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
        &from_address,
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
    transport.check_credentials(&MailCaller::new(ctx.user_id, false))?;

    let draft = ctx
        .store
        .get_draft(&parsed.draft)?
        .ok_or_else(|| RingError::invalid_input(format!("unknown draft '{}'", parsed.draft)))?;
    if draft.user_id != ctx.user_id {
        return Err(RingError::policy_denied("draft belongs to another user"));
    }
    if draft.run_id != ctx.run_id {
        return Err(RingError::policy_denied("draft belongs to another run"));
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
    let from_address =
        ctx.store.derive_from_address(ctx.user_id, None, &mctx.mail_config.from_address)?;
    let check_input = DraftCheckInput {
        from: from_address.clone(),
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
        &from_address,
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
    file: Value,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    max_chars: Option<usize>,
}

async fn preview_read_document(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: ReadDocumentArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document extractor context unavailable"))?;
    let extractor = dctx
        .extractor
        .ok_or_else(|| RingError::new("unavailable", "document extractor is not configured"))?;

    let cap = parsed
        .max_chars
        .unwrap_or(READ_DOCUMENT_DEFAULT_CHARS)
        .clamp(500, 6000);

    let try_vault_note = || -> Option<RingResult<PreviewOutcome>> {
        let raw_str = parsed.file.as_str()?.trim();
        let note_rel = raw_str
            .split_once(":/")
            .map(|(_, rest)| rest)
            .unwrap_or(raw_str)
            .trim_start_matches('/');
        if note_rel.is_empty() {
            return None;
        }
        let vault = dctx.tool_deps.and_then(|td| td.company_vault.as_ref())?;
        let caller = dctx.caller?;
        match vault.read_note(caller, note_rel) {
            Ok(Some(content)) => {
                let total_chars = content.chars().count();
                let clipped: String = if total_chars > cap {
                    content.chars().take(cap).collect()
                } else {
                    content
                };
                let truncated = total_chars > cap;
                let wrapped = wrap_evidence(&clipped);
                let taint_added = vec![Taint {
                    level: TaintLevel::Content,
                    source: TaintSource::Kb,
                    source_ref: format!("vault:{note_rel}"),
                    step_id: ctx.step_id.to_owned(),
                }];
                Some(Ok(PreviewOutcome::Result {
                    value: json!({
                        "ok": true,
                        "file": note_rel,
                        "kind": "markdown",
                        "pages": 1,
                        "text": wrapped,
                        "truncated": truncated,
                        "requires_review": false,
                    }),
                    taint_added,
                }))
            }
            // Not a vault note either: the file error is the useful one.
            Ok(None) | Err(_) => None,
        }
    };

    let raw_file_val = match parsed.file.as_str().and_then(extract_artifact_or_doc_ref) {
        Some(extracted) => Value::String(extracted),
        None => parsed.file.clone(),
    };
    let raw_is_artifact = raw_file_val
        .as_str()
        .is_some_and(|s| {
            let t = s.trim_start();
            t.starts_with("artifact:/") || t.starts_with("artifacts:/") || t.starts_with("artifacts/")
        });
    let (bytes, name, vpath_str) = match load_document_bytes(&raw_file_val, ctx, mail_ctx).await {
        Ok(pair) => pair,
        Err(err) => {
            // Artifact references resolve exclusively via the registry;
            // never fall back to vault notes for them.
            if !raw_is_artifact {
                if let Some(res) = try_vault_note() {
                    return res;
                }
            }
            return Err(err);
        }
    };
/// Allowlisted UTF-8 source/config extensions readable directly in `read_document`
/// without executing anything. Content is still wrapped in `wrap_evidence` and tainted.
fn is_allowlisted_text_code_ext(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("rs" | "ts" | "tsx" | "js" | "py" | "toml" | "json" | "yaml" | "yml")
    )
}

    let (page_count, selected_raw, kind_str, base_truncated, requires_review) =
        if is_allowlisted_text_code_ext(&name) {
            let text = String::from_utf8(bytes).map_err(|e| {
                RingError::invalid_input(format!(
                    "code/config file '{name}' is not valid UTF-8: {e}"
                ))
            })?;
            (1usize, text, "text".to_owned(), false, false)
        } else {
            let extracted = extractor
                .extract_for_agent(bytes, &name, dctx.allow_vision)
                .await?;
            let pc = extracted.pages.len();
            let sel = match parsed.page {
                Some(p) => {
                    if p == 0 || p > pc {
                        return Err(RingError::invalid_input(format!(
                            "requested page {p} out of range (1..={pc})"
                        )));
                    }
                    extracted.pages[p - 1].clone()
                }
                None => extracted.pages.join("\n\n"),
            };
            (
                pc,
                sel,
                extracted.kind,
                extracted.truncated,
                extracted.requires_review,
            )
        };

    let total_chars = selected_raw.chars().count();
    let clipped: String = if total_chars > cap {
        selected_raw.chars().take(cap).collect()
    } else {
        selected_raw
    };
    let truncated = base_truncated || total_chars > cap;
    let wrapped = wrap_evidence(&clipped);

    let taint_added = vec![Taint {
        level: TaintLevel::Content,
        source: TaintSource::File,
        source_ref: vpath_str.clone(),
        step_id: ctx.step_id.to_owned(),
    }];

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "file": vpath_str,
            "kind": kind_str,
            "pages": page_count,
            "text": wrapped,
            "truncated": truncated,
            "requires_review": requires_review,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemorySaveArgs {
    kind: String,
    key: String,
    value: String,
}

async fn preview_memory_save(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    let parsed: MemorySaveArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if !matches!(
        parsed.kind.as_str(),
        "fact" | "project_folder" | "preference"
    ) {
        return Err(RingError::invalid_input(format!(
            "invalid memory_save kind '{}'",
            parsed.kind
        )));
    }
    let key = parsed.key.trim();
    if key.is_empty() || key.chars().count() > 60 {
        return Err(RingError::invalid_input(
            "memory_save key must be 1..=60 chars",
        ));
    }
    let raw_value = parsed.value.trim();
    if raw_value.is_empty() || raw_value.chars().count() > 300 {
        return Err(RingError::invalid_input(
            "memory_save value must be 1..=300 chars",
        ));
    }
    let value = if parsed.kind == "project_folder" {
        normalize_project_folder_vpath(ctx.roots, raw_value)?
    } else {
        raw_value.to_owned()
    };

    let preview = json!({
        "kind": "memory",
        "items": [{
            "kind": parsed.kind,
            "key": key,
            "value": value,
        }],
    });
    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::MemorySave {
            kind: parsed.kind,
            key: key.to_owned(),
            value,
            tainted: ctx.has_content_taint,
        }),
    })
}

fn normalize_project_folder_vpath(roots: &RingRoots, raw: &str) -> RingResult<String> {
    match roots.parse(raw) {
        Ok(vp) => Ok(vp.as_str().to_owned()),
        Err(orig_err) => {
            let slashed = raw.trim().replace('\\', "/");
            let (head, rest) = slashed.split_once('/').unwrap_or((&slashed, ""));
            let head_root = head.strip_suffix(':').unwrap_or(head);
            let matched = roots
                .available_names()
                .into_iter()
                .find(|avail| avail.eq_ignore_ascii_case(head_root));
            if let Some(root_name) = matched {
                let candidate = format!("{root_name}:/{}", rest.trim_start_matches('/'));
                return Ok(roots.parse(&candidate)?.as_str().to_owned());
            }
            Err(orig_err)
        }
    }
}

async fn preview_reused_tool(
    name: &str,
    mut args: Value,
    ctx: &mut ToolRunCtx<'_>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let deps = doc_ctx
        .and_then(|d| d.tool_deps)
        .ok_or_else(|| RingError::new("unavailable", "daemon tool dependencies unavailable"))?;

    let mut resolved_csv_vp: Option<VPath> = None;
    if name == "verify_calculation" {
        if let Some(obj) = args.as_object_mut() {
            let has_csv = obj
                .get("csv")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty());
            if !has_csv {
                if let Some(raw_path_val) = obj.get("csv_path").and_then(|v| v.as_str()) {
                    let trimmed_ref = raw_path_val.trim();
                    if !trimmed_ref.is_empty() {
                        if !FileRef::is_handle_str(trimmed_ref) && !trimmed_ref.contains(":/") {
                            return Err(RingError::invalid_input(format!(
                                "verify_calculation csv_path '{trimmed_ref}' must be a file handle (fN) or virtual path"
                            )));
                        }
                        let raw_ref = trimmed_ref.to_owned();
                        let fref = if FileRef::is_handle_str(&raw_ref) {
                            FileRef::Handle(raw_ref)
                        } else {
                            FileRef::VPath(VPath::parse_syntax(&raw_ref)?)
                        };
                        let (_, vp) = resolve_file_ref(&fref, ctx)?;
                        if !ctx.pins.source_root.is_empty()
                            && !ctx
                                .pins
                                .source_root
                                .iter()
                                .any(|p| vpath_matches_pin(&vp, p))
                        {
                            return Err(RingError::pin_violation(format!(
                                "source '{vp}' is outside pinned source_root"
                            )));
                        }
                        let bytes = ctx.host.read(&vp, READ_DOCUMENT_MAX_BYTES).await?;
                        let text = String::from_utf8(bytes).map_err(|e| {
                            RingError::invalid_input(format!("CSV '{vp}' is not valid UTF-8: {e}"))
                        })?;
                        obj.insert("csv".to_owned(), Value::String(text));
                        obj.remove("csv_path");
                        resolved_csv_vp = Some(vp);
                    }
                }
            }
        }
    }

    let call = ToolCall {
        id: format!("ring_{name}_{}", ctx.step_id),
        name: name.to_owned(),
        arguments: args.clone(),
    };
    let caller = doc_ctx.and_then(|d| d.caller);
    let res = execute_tool_call_with_caller(deps, &call, None, caller)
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
            obj.entry("vpath".to_owned())
                .or_insert_with(|| Value::String(format!("artifact:/{}", res.artifacts[0].id)));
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
    } else if let Some(vp) = resolved_csv_vp {
        vec![Taint {
            level: TaintLevel::Content,
            source: TaintSource::File,
            source_ref: vp.as_str().to_owned(),
            step_id: ctx.step_id.to_owned(),
        }]
    } else if res.output.trim_start().starts_with(EVIDENCE_PREFIX)
        || matches!(
            name,
            "vault_query"
                | "vault_notes"
                | "discovery_baselines"
                | "web_fetch"
                | "read_file"
                | "email_read"
                | "email_search"
        )
    {
        vec![Taint {
            level: TaintLevel::Content,
            source: if name == "kb_search"
                || matches!(name, "vault_query" | "vault_notes" | "discovery_baselines")
            {
                TaintSource::Kb
            } else if name.starts_with("email_") {
                TaintSource::Email
            } else {
                TaintSource::File
            },
            source_ref: format!("tool:{name}"),
            step_id: ctx.step_id.to_owned(),
        }]
    } else {
        Vec::new()
    };

    Ok(PreviewOutcome::Result { value, taint_added })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindDuplicatesArgs {
    root: String,
    #[serde(default = "default_true")]
    recursive: bool,
    #[serde(default)]
    min_size_kb: u64,
}

fn default_true() -> bool {
    true
}

async fn preview_find_duplicates(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    let parsed: FindDuplicatesArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let root_vp = ctx.roots.parse(&parsed.root)?;
    if !ctx.pins.source_root.is_empty()
        && !ctx
            .pins
            .source_root
            .iter()
            .any(|p| vpath_matches_pin(&root_vp, p))
    {
        return Err(RingError::pin_violation(format!(
            "source '{root_vp}' is outside pinned source_root"
        )));
    }

    let depth = if parsed.recursive { 8 } else { 1 };
    let min_bytes = parsed.min_size_kb.saturating_mul(1024);
    let entries = ctx.host.list(&root_vp, depth, 20_000).await?;

    let mut by_size: BTreeMap<u64, Vec<FileMeta>> = BTreeMap::new();
    for meta in entries {
        if !meta.is_dir && meta.size >= min_bytes {
            by_size.entry(meta.size).or_default().push(meta);
        }
    }

    let mut by_hash: BTreeMap<(u64, String), Vec<FileMeta>> = BTreeMap::new();
    for (size, candidates) in by_size {
        if candidates.len() < 2 {
            continue;
        }
        for meta in candidates {
            let sha = ctx.host.hash(&meta.path).await?;
            by_hash.entry((size, sha)).or_default().push(meta);
        }
    }

    let mut dup_groups: Vec<(u64, String, Vec<FileMeta>)> = by_hash
        .into_iter()
        .filter_map(|((size, sha), mut items)| {
            if items.len() < 2 {
                return None;
            }
            items.sort_by(|a, b| {
                a.modified_ns
                    .cmp(&b.modified_ns)
                    .then_with(|| a.modified.cmp(&b.modified))
                    .then_with(|| a.path.as_str().len().cmp(&b.path.as_str().len()))
                    .then_with(|| a.path.as_str().cmp(b.path.as_str()))
            });
            Some((size, sha, items))
        })
        .collect();

    dup_groups.sort_by(|a, b| {
        let ra = a.0.saturating_mul((a.2.len() - 1) as u64);
        let rb = b.0.saturating_mul((b.2.len() - 1) as u64);
        rb.cmp(&ra).then_with(|| a.1.cmp(&b.1))
    });

    let group_count = dup_groups.len();
    let mut extra_count = 0usize;
    let mut reclaim_bytes = 0u64;
    let mut groups_json = Vec::new();
    let mut flat_extras = Vec::new();

    for (idx, (size, sha, items)) in dup_groups.into_iter().enumerate() {
        let mut iter = items.into_iter();
        let keep_meta = iter.next().expect("group has >=2 entries");
        let keep_rec = ctx.schema_ctx.register_file(keep_meta);
        let mut extra_handles = Vec::new();
        for ext_meta in iter {
            let rec = ctx.schema_ctx.register_file(ext_meta);
            extra_handles.push(rec.h.clone());
            flat_extras.push(rec.h);
            extra_count += 1;
            reclaim_bytes = reclaim_bytes.saturating_add(size);
        }
        if idx < 50 {
            groups_json.push(json!({
                "sha256": sha,
                "size": size,
                "keep": keep_rec.h,
                "extra": extra_handles,
            }));
        }
    }

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "groups": groups_json,
            "group_count": group_count,
            "extra_count": extra_count,
            "reclaim_bytes": reclaim_bytes,
            "extras": flat_extras,
        }),
        taint_added: Vec::new(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveFilesArgs {
    files: Vec<FileRef>,
    archive: String,
    #[serde(default)]
    remove_originals: bool,
}

async fn preview_archive_files(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    let parsed: ArchiveFilesArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if parsed.files.is_empty() || parsed.files.len() > 200 {
        return Err(RingError::invalid_input("files must have 1..=200 entries"));
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut src_vpaths: Vec<VPath> = Vec::new();
    for fref in parsed.files {
        let (key, vp) = resolve_file_ref(&fref, ctx)?;
        if seen.insert(key) {
            src_vpaths.push(vp);
        }
    }

    let first_parent = src_vpaths[0]
        .parent()
        .ok_or_else(|| RingError::invalid_input("first source missing parent directory"))?;
    let archive_vp = if parsed.archive.contains(":/") {
        ctx.roots.parse(&parsed.archive)?
    } else {
        let clean = validate_entry_name(parsed.archive.trim(), false)?;
        let fname = if clean.to_ascii_lowercase().ends_with(".zip") {
            clean
        } else {
            format!("{clean}.zip")
        };
        first_parent.join(&fname)?
    };
    let archive_name = archive_vp
        .file_name()
        .ok_or_else(|| RingError::invalid_input("archive must include a filename"))?;
    if !archive_name.to_ascii_lowercase().ends_with(".zip") {
        return Err(RingError::invalid_input("archive path must end with .zip"));
    }

    if !ctx.pins.source_root.is_empty() {
        for src in &src_vpaths {
            if !ctx
                .pins
                .source_root
                .iter()
                .any(|p| vpath_matches_pin(src, p))
            {
                return Err(RingError::pin_violation(format!(
                    "source '{src}' is outside pinned source_root"
                )));
            }
        }
    }
    if !ctx.pins.dest_root.is_empty()
        && !ctx
            .pins
            .dest_root
            .iter()
            .any(|p| vpath_matches_pin(&archive_vp, p))
    {
        return Err(RingError::pin_violation(format!(
            "destination '{archive_vp}' is outside pinned dest_root"
        )));
    }

    let mut requests = vec![BatchRequest::Archive {
        to: archive_vp.clone(),
        sources: src_vpaths.clone(),
    }];
    if parsed.remove_originals {
        for src in &src_vpaths {
            requests.push(BatchRequest::Trash { from: src.clone() });
        }
    }

    let batch = plan_batch(
        ctx.host,
        BatchOpKind::Archive,
        requests,
        ConflictPolicy::Rename,
    )
    .await?;
    check_pins(ctx.pins, &batch)?;
    let preview = serde_json::to_value(&batch.preview)
        .map_err(|e| RingError::internal(format!("failed serializing preview: {e}")))?;

    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::Archive {
            batch: Box::new(batch),
            archive_vp,
            source_count: src_vpaths.len(),
            remove_originals: parsed.remove_originals,
        }),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractTableArgs {
    file: Value,
    #[serde(default)]
    sheet_or_page: Option<usize>,
    #[serde(default)]
    header_hint: Option<String>,
}

async fn preview_extract_table(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: ExtractTableArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if let Some(hint) = parsed.header_hint.as_deref() {
        if hint.chars().count() > 120 {
            return Err(RingError::invalid_input("header_hint exceeds 120 chars"));
        }
    }
    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document extractor context unavailable"))?;
    let extractor = dctx
        .extractor
        .ok_or_else(|| RingError::new("unavailable", "document extractor is not configured"))?;

    let (bytes, name, vpath_str) = load_document_bytes(&parsed.file, ctx, mail_ctx).await?;
    let extracted = extractor
        .extract_for_agent(bytes, &name, dctx.allow_vision)
        .await?;

    let doc_table = if let Some(sp) = parsed.sheet_or_page {
        extracted
            .tables
            .iter()
            .find(|t| t.page == Some(sp as u32))
            .or_else(|| extracted.tables.get(sp.saturating_sub(1)))
            .ok_or_else(|| {
                RingError::not_found(
                    "not_found",
                    format!("no table found at sheet/page {sp} in '{vpath_str}'"),
                )
            })?
            .clone()
    } else {
        // shortcut: no explicit table selector, add C6.3 amendment if evals need it
        select_table_deterministically(extracted.tables, parsed.header_hint.as_deref())
            .ok_or_else(|| RingError::invalid_input(format!("no table found in '{vpath_str}'")))?
    };

    let cell_verified = !extracted.requires_review;
    let rows: Vec<Vec<StoredCell>> = doc_table
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|val| StoredCell {
                    raw: val.as_text(),
                    value: val,
                    verified: cell_verified,
                    quote: None,
                })
                .collect()
        })
        .collect();
    let stored = ctx.schema_ctx.register_table(StoredTable {
        id: String::new(),
        name: doc_table.name,
        headers: doc_table.header,
        rows,
        requires_review: extracted.requires_review,
        source: vpath_str.clone(),
    });

    let numeric_cols: Vec<bool> = (0..stored.headers.len())
        .map(|c| {
            let mut has_num = false;
            for row in &stored.rows {
                match row.get(c).map(|cell| &cell.value) {
                    Some(TableCellValue::Number(_)) => has_num = true,
                    Some(TableCellValue::Empty) | None => {}
                    Some(TableCellValue::Text(s)) => {
                        if parse_numeric_claim(s).is_some() {
                            has_num = true;
                        } else {
                            return false;
                        }
                    }
                    Some(TableCellValue::Date(_)) => return false,
                }
            }
            has_num
        })
        .collect();

    let facts = compute_table_facts(&stored, &numeric_cols);
    let preview_rows: Vec<Vec<String>> = stored
        .rows
        .iter()
        .take(5)
        .map(|r| r.iter().map(StoredCell::display_text).collect())
        .collect();

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "table": stored.id,
            "name": stored.name,
            "headers": stored.headers,
            "row_count": stored.rows.len(),
            "preview_rows": preview_rows,
            "requires_review": stored.requires_review,
            "source": vpath_str.clone(),
            "facts": facts,
        }),
        taint_added: vec![Taint {
            level: TaintLevel::Content,
            source: TaintSource::File,
            source_ref: vpath_str,
            step_id: ctx.step_id.to_owned(),
        }],
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CalcTableArgs {
    file: Value,
    value: String,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    group_by: Option<String>,
    #[serde(default)]
    where_column: Option<String>,
    #[serde(default)]
    where_equals: Option<String>,
}

fn find_column(headers: &[String], name: &str) -> RingResult<usize> {
    let wanted = name.trim();
    headers
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(wanted))
        .ok_or_else(|| {
            RingError::invalid_input(format!(
                "no column '{wanted}'; the columns are: {}. If it can be worked out from two of them, call calc_table again with value set to, for example, \"{} - {}\"",
                headers.join(", "),
                headers.get(headers.len().saturating_sub(2)).map_or("", String::as_str),
                headers.last().map_or("", String::as_str)
            ))
        })
}

/// A column, or `A op B` over two columns.
fn parse_calc_value(headers: &[String], expr: &str) -> RingResult<(usize, Option<(char, usize)>)> {
    let whole = find_column(headers, expr);
    if whole.is_err() {
        for (i, op) in expr.char_indices().filter(|(_, c)| "+-*/".contains(*c)) {
            if let (Ok(a), Ok(b)) = (
                find_column(headers, &expr[..i]),
                find_column(headers, &expr[i + 1..]),
            ) {
                return Ok((a, Some((op, b))));
            }
        }
    }
    whole.map(|a| (a, None))
}

fn round_calc(n: f64) -> f64 {
    (n * 10_000.0).round() / 10_000.0
}

/// Exact arithmetic over a table, so the model never adds up columns itself.
async fn preview_calc_table(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: CalcTableArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document extractor context unavailable"))?;
    let extractor = dctx
        .extractor
        .ok_or_else(|| RingError::new("unavailable", "document extractor is not configured"))?;
    let (bytes, name, source) = load_document_bytes(&parsed.file, ctx, mail_ctx).await?;
    let extracted = extractor
        .extract_for_agent(bytes, &name, dctx.allow_vision)
        .await?;
    let requires_review = extracted.requires_review;
    let table = select_table_deterministically(extracted.tables, Some(&parsed.value))
        .ok_or_else(|| RingError::invalid_input(format!("no table found in '{source}'")))?;
    let mut value = calc_table(&table, &parsed)?;
    value["source"] = json!(source);
    value["requires_review"] = json!(requires_review);
    Ok(PreviewOutcome::Result {
        value,
        taint_added: vec![Taint {
            level: TaintLevel::Content,
            source: TaintSource::File,
            source_ref: source,
            step_id: ctx.step_id.to_owned(),
        }],
    })
}

fn calc_table(table: &crate::ring::types::DocTable, args: &CalcTableArgs) -> RingResult<Value> {
    let blank = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (left, right) = parse_calc_value(&table.header, &args.value)?;
    let group = blank(&args.group_by)
        .map(|g| find_column(&table.header, &g))
        .transpose()?;
    let filter = match (blank(&args.where_column), blank(&args.where_equals)) {
        (Some(col), Some(want)) => Some((find_column(&table.header, &col)?, want)),
        (None, None) => None,
        _ => {
            return Err(RingError::invalid_input(
                "where_column and where_equals must be used together",
            ))
        }
    };
    let op = args.op.as_deref().unwrap_or("sum");
    if !matches!(op, "sum" | "avg" | "min" | "max" | "count") {
        return Err(RingError::invalid_input(format!("unknown op '{op}'")));
    }
    let text = |row: &[TableCellValue], i: usize| -> String {
        row.get(i)
            .map(TableCellValue::as_text)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let number = |row: &[TableCellValue], i: usize| match row.get(i) {
        Some(TableCellValue::Number(n)) => Some(*n),
        Some(cell) => parse_numeric_claim(&cell.as_text()),
        None => None,
    };
    let mut groups: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let (mut used, mut skipped) = (0usize, 0usize);
    for row in &table.rows {
        if let Some((col, want)) = &filter {
            // "September" should match "Sep" and the other way round.
            let (have, want) = (text(row, *col).to_lowercase(), want.to_lowercase());
            let short = have.len().min(want.len()) >= 3
                && (have.starts_with(&want) || want.starts_with(&have));
            if have != want && !short {
                continue;
            }
        }
        let result = match right {
            None => number(row, left),
            Some((sign, col)) => number(row, left)
                .zip(number(row, col))
                .map(|(a, b)| match sign {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    _ => a / b,
                }),
        };
        match result.filter(|n| n.is_finite()) {
            Some(n) => {
                used += 1;
                let key = group
                    .map(|g| text(row, g))
                    .unwrap_or_else(|| "all rows".to_owned());
                groups.entry(key).or_default().push(n);
            }
            None => skipped += 1,
        }
    }
    if used == 0 {
        return Err(RingError::invalid_input(format!(
            "no rows with numbers matched; the columns are: {}",
            table.header.join(", ")
        )));
    }
    let apply = |v: &[f64]| {
        round_calc(match op {
            "avg" => v.iter().sum::<f64>() / v.len() as f64,
            "min" => v.iter().copied().fold(f64::INFINITY, f64::min),
            "max" => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            "count" => v.len() as f64,
            _ => v.iter().sum(),
        })
    };
    let all: Vec<f64> = groups.values().flatten().copied().collect();
    let mut results: Vec<(String, f64)> =
        groups.iter().map(|(k, v)| (k.clone(), apply(v))).collect();
    results.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut value = json!({
        "ok": true,
        "calculated": format!("{op} of {}", args.value.trim()),
        "rows_used": used,
        "rows_without_numbers": skipped,
        "overall": apply(&all),
    });
    if let Some((group_col, (first, last))) = group.zip(results.first().zip(results.last())) {
        value["by"] = json!(table.header[group_col]);
        value["results"] = results
            .iter()
            .take(40)
            .map(|(k, v)| json!({ "name": k, "value": v }))
            .collect();
        value["highest"] = json!(first.0);
        value["lowest"] = json!(last.0);
        value["difference_highest_lowest"] = json!(round_calc(first.1 - last.1));
    }
    Ok(value)
}

fn select_table_deterministically(
    tables: Vec<crate::ring::types::DocTable>,
    header_hint: Option<&str>,
) -> Option<crate::ring::types::DocTable> {
    if tables.len() <= 1 {
        return tables.into_iter().next();
    }
    let hint_words: Vec<String> = header_hint
        .unwrap_or("")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| !w.is_empty())
        .collect();
    tables.into_iter().max_by_key(|t| {
        let header_lower = t.header.join(" ").to_ascii_lowercase();
        let name_lower = t.name.to_ascii_lowercase();
        let hint_hits = hint_words
            .iter()
            .filter(|w| header_lower.contains(w.as_str()) || name_lower.contains(w.as_str()))
            .count();
        let area = t.rows.len().saturating_mul(t.header.len().max(1));
        (hint_hits, area)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractFieldInput {
    name: String,
    #[serde(rename = "type")]
    field_type: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractFieldsArgs {
    files: Vec<FileRef>,
    fields: Vec<ExtractFieldInput>,
}

async fn preview_extract_fields(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
    extract_ctx: Option<&mut ExtractRunCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: ExtractFieldsArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    if parsed.files.is_empty() || parsed.files.len() > 40 {
        return Err(RingError::invalid_input("files must have 1..=40 entries"));
    }
    if parsed.fields.is_empty() || parsed.fields.len() > 12 {
        return Err(RingError::invalid_input("fields must have 1..=12 entries"));
    }

    let name_re = Regex::new(r"^[a-z][a-z0-9_]{0,31}$").expect("valid regex");
    let mut specs = Vec::with_capacity(parsed.fields.len());
    for f in parsed.fields {
        if !name_re.is_match(&f.name) {
            return Err(RingError::invalid_input(format!(
                "invalid field name '{}'",
                f.name
            )));
        }
        if !matches!(
            f.field_type.as_str(),
            "string" | "number" | "money" | "date"
        ) {
            return Err(RingError::invalid_input(format!(
                "invalid field type '{}'",
                f.field_type
            )));
        }
        if let Some(desc) = f.description.as_deref() {
            if desc.chars().count() > 120 {
                return Err(RingError::invalid_input(
                    "field description exceeds 120 chars",
                ));
            }
        }
        specs.push(ExtractFieldClaimSpec {
            name: f.name,
            field_type: f.field_type,
            description: f.description,
        });
    }

    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document extractor context unavailable"))?;
    let extractor = dctx
        .extractor
        .ok_or_else(|| RingError::new("unavailable", "document extractor is not configured"))?;
    let ectx = extract_ctx.ok_or_else(|| {
        RingError::new("unavailable", "LLM context unavailable for extract_fields")
    })?;

    let mut seen: HashSet<String> = HashSet::new();
    // (bytes, display_name, vpath_str). Artifact references resolve via the
    // registry (never via Roots); everything else via handle/vpath/host.
    let mut targets: Vec<(Vec<u8>, String, String)> = Vec::new();
    for fref in parsed.files {
        let artifact_spec: Option<String> = match &fref {
            FileRef::VPath(vp) if vp.root() == "artifact" => Some(vp.as_str().to_owned()),
            FileRef::Handle(h) => ctx
                .schema_ctx
                .handles
                .get(h)
                .filter(|rec| rec.path.root() == "artifact")
                .map(|rec| rec.path.as_str().to_owned()),
            _ => None,
        };
        if let Some(spec) = artifact_spec {
            let Some((bytes, name)) = resolve_artifact_bytes(&spec, mail_ctx)? else {
                return Err(RingError::invalid_input(format!(
                    "artifact '{spec}' cannot be resolved without an artifact registry"
                )));
            };
            if seen.insert(spec.clone()) {
                targets.push((bytes, name, spec));
            }
            continue;
        }
        let (key, vp) = resolve_file_ref(&fref, ctx)?;
        if vp.root() == "artifact" {
            let spec = vp.as_str().to_owned();
            let Some((bytes, name)) = resolve_artifact_bytes(&spec, mail_ctx)? else {
                return Err(RingError::invalid_input(format!(
                    "artifact '{spec}' cannot be resolved without an artifact registry"
                )));
            };
            if seen.insert(spec.clone()) {
                targets.push((bytes, name, spec));
            }
            continue;
        }
        if !ctx.pins.source_root.is_empty()
            && !ctx
                .pins
                .source_root
                .iter()
                .any(|p| vpath_matches_pin(&vp, p))
        {
            return Err(RingError::pin_violation(format!(
                "source '{vp}' is outside pinned source_root"
            )));
        }
        if seen.insert(key) {
            let display_name = vp.file_name().unwrap_or(vp.as_str()).to_owned();
            let bytes = ctx.host.read(&vp, READ_DOCUMENT_MAX_BYTES).await?;
            targets.push((bytes, display_name, vp.as_str().to_owned()));
        }
    }

    let mut rows: Vec<Vec<StoredCell>> = Vec::with_capacity(targets.len());
    let mut verified_cells = 0usize;
    let mut unverified_cells = 0usize;
    let mut unverified_rows: Vec<String> = Vec::new();
    let mut any_requires_review = false;
    let mut taint_added = Vec::new();

    for (idx, (bytes, display_name, vpath_str)) in targets.iter().enumerate() {
        if let Some(tx) = ectx.progress_tx {
            let _ = tx.send(json!({
                "run_id": ctx.run_id,
                "id": format!("tc_ext_{idx}"),
                "name": "extract_fields",
                "arguments": { "file": vpath_str, "index": idx + 1, "total": targets.len() },
                "step_id": ctx.step_id,
            }));
        }

        let extracted_res = extractor
            .extract_for_agent(bytes.clone(), display_name, dctx.allow_vision)
            .await;

        let mut row = Vec::with_capacity(specs.len() + 1);
        row.push(StoredCell {
            value: TableCellValue::Text(display_name.clone()),
            verified: true,
            quote: None,
            raw: display_name.clone(),
        });

        let extracted = match extracted_res {
            Ok(doc) => doc,
            Err(_) => {
                any_requires_review = true;
                unverified_rows.push(vpath_str.clone());
                for _ in &specs {
                    unverified_cells += 1;
                    row.push(StoredCell {
                        value: TableCellValue::Text("unreadable".to_owned()),
                        verified: false,
                        quote: None,
                        raw: "unreadable".to_owned(),
                    });
                }
                rows.push(row);
                continue;
            }
        };

        taint_added.push(Taint {
            level: TaintLevel::Content,
            source: TaintSource::File,
            source_ref: vpath_str.clone(),
            step_id: ctx.step_id.to_owned(),
        });
        if extracted.requires_review {
            any_requires_review = true;
        }

        let full_text = extracted.pages.join("\n\n");
        let claims = call_extract_fields(
            ectx.llm,
            display_name,
            &full_text,
            &specs,
            ectx.model_calls,
            ectx.model_used,
        )
        .await?;

        let mut row_has_unverified = false;
        for f in &specs {
            let claim = claims.get(&f.name);
            let cell = verify_extracted_cell(&full_text, f, claim);
            if cell.verified {
                verified_cells += 1;
            } else {
                unverified_cells += 1;
                row_has_unverified = true;
                any_requires_review = true;
            }
            row.push(cell);
        }
        if row_has_unverified {
            unverified_rows.push(vpath_str.clone());
        }
        rows.push(row);
    }

    let mut headers = Vec::with_capacity(specs.len() + 1);
    headers.push("file".to_owned());
    for f in &specs {
        headers.push(f.name.clone());
    }
    let source_label = if targets.len() == 1 {
        targets[0].2.clone()
    } else {
        format!("{} files", targets.len())
    };
    let stored = ctx.schema_ctx.register_table(StoredTable {
        id: String::new(),
        name: "extracted".to_owned(),
        headers,
        rows,
        requires_review: any_requires_review,
        source: source_label,
    });

    let mut numeric_cols = Vec::with_capacity(specs.len() + 1);
    numeric_cols.push(false);
    for f in &specs {
        numeric_cols.push(matches!(f.field_type.as_str(), "number" | "money"));
    }
    let facts = compute_table_facts(&stored, &numeric_cols);
    let preview_rows: Vec<Vec<String>> = stored
        .rows
        .iter()
        .take(5)
        .map(|r| r.iter().map(StoredCell::display_text).collect())
        .collect();

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "table": stored.id,
            "headers": stored.headers,
            "row_count": stored.rows.len(),
            "verified_cells": verified_cells,
            "unverified_cells": unverified_cells,
            "unverified": unverified_rows,
            "requires_review": stored.requires_review,
            "preview_rows": preview_rows,
            "facts": facts,
        }),
        taint_added,
    })
}

fn verify_extracted_cell(
    full_text: &str,
    field: &ExtractFieldClaimSpec,
    claim: Option<&ExtractedFieldClaim>,
) -> StoredCell {
    let raw_val = claim
        .and_then(|c| c.value.as_deref())
        .map(str::trim)
        .unwrap_or("");
    let raw_quote = claim
        .and_then(|c| c.quote.as_deref())
        .map(str::trim)
        .unwrap_or("");

    if raw_val.is_empty() || raw_quote.is_empty() {
        return StoredCell {
            value: TableCellValue::Text(raw_val.to_owned()),
            verified: false,
            quote: if raw_quote.is_empty() {
                None
            } else {
                Some(raw_quote.to_owned())
            },
            raw: if raw_val.is_empty() {
                "missing".to_owned()
            } else {
                raw_val.to_owned()
            },
        };
    }

    let norm_text = normalize_whitespace_lower(full_text);
    let norm_quote = normalize_whitespace_lower(raw_quote);
    if !norm_text.contains(&norm_quote) {
        return StoredCell {
            value: TableCellValue::Text(raw_val.to_owned()),
            verified: false,
            quote: Some(raw_quote.to_owned()),
            raw: raw_val.to_owned(),
        };
    }

    match field.field_type.as_str() {
        "number" | "money" => {
            let Some(val_num) = parse_numeric_claim(raw_val) else {
                return StoredCell {
                    value: TableCellValue::Text(raw_val.to_owned()),
                    verified: false,
                    quote: Some(raw_quote.to_owned()),
                    raw: raw_val.to_owned(),
                };
            };
            let quote_nums = extract_numbers_in_quote(raw_quote);
            let value_in_quote = quote_nums.iter().any(|&qn| (qn - val_num).abs() < 1e-6);
            if !value_in_quote {
                return StoredCell {
                    value: TableCellValue::Text(raw_val.to_owned()),
                    verified: false,
                    quote: Some(raw_quote.to_owned()),
                    raw: raw_val.to_owned(),
                };
            }
            if has_conflicting_label_values(
                full_text,
                &field.name,
                field.description.as_deref(),
                val_num,
            ) {
                return StoredCell {
                    value: TableCellValue::Text(raw_val.to_owned()),
                    verified: false,
                    quote: Some(raw_quote.to_owned()),
                    raw: raw_val.to_owned(),
                };
            }
            StoredCell {
                value: TableCellValue::Number(val_num),
                verified: true,
                quote: Some(raw_quote.to_owned()),
                raw: raw_val.to_owned(),
            }
        }
        "date" => {
            let norm_val = normalize_alnum_lower(raw_val);
            let norm_q = normalize_alnum_lower(raw_quote);
            let ok = !norm_val.is_empty() && norm_q.contains(&norm_val);
            StoredCell {
                value: if ok {
                    TableCellValue::Date(raw_val.to_owned())
                } else {
                    TableCellValue::Text(raw_val.to_owned())
                },
                verified: ok,
                quote: Some(raw_quote.to_owned()),
                raw: raw_val.to_owned(),
            }
        }
        _ => {
            let norm_val = normalize_whitespace_lower(raw_val);
            let ok = !norm_val.is_empty() && norm_quote.contains(&norm_val);
            StoredCell {
                value: TableCellValue::Text(raw_val.to_owned()),
                verified: ok,
                quote: Some(raw_quote.to_owned()),
                raw: raw_val.to_owned(),
            }
        }
    }
}

fn normalize_whitespace_lower(s: &str) -> String {
    s.split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_alnum_lower(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn parse_numeric_claim(raw: &str) -> Option<f64> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '$' | '€' | '£' | '¥' | '₹' | ' '));
    let stripped = trimmed
        .strip_prefix("USD")
        .or_else(|| trimmed.strip_prefix("EUR"))
        .or_else(|| trimmed.strip_prefix("GBP"))
        .or_else(|| trimmed.strip_prefix("CHF"))
        .or_else(|| trimmed.strip_prefix("INR"))
        .unwrap_or(trimmed)
        .trim()
        .trim_matches(|c: char| matches!(c, '$' | '€' | '£' | '¥' | '₹' | ' '));
    if stripped.is_empty() {
        return None;
    }
    let clean = stripped.replace([',', ' '], "");
    let n = clean.parse::<f64>().ok()?;
    if n.is_finite() {
        Some(n)
    } else {
        None
    }
}

fn extract_numbers_in_quote(quote: &str) -> Vec<f64> {
    let re = Regex::new(r"-?\d[\d,]*(?:\.\d+)?").expect("valid regex");
    re.find_iter(quote)
        .filter_map(|m| m.as_str().replace(',', "").parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .collect()
}

fn has_conflicting_label_values(
    full_text: &str,
    field_name: &str,
    description: Option<&str>,
    claimed: f64,
) -> bool {
    let mut labels = vec![field_name.replace('_', " ")];
    if let Some(last) = field_name.rsplit('_').next() {
        if last.len() >= 3 && !labels.iter().any(|l| l.eq_ignore_ascii_case(last)) {
            labels.push(last.to_owned());
        }
    }
    if let Some(desc) = description {
        let low = desc.trim();
        if !low.is_empty() && low.split_whitespace().count() <= 3 {
            labels.push(low.to_owned());
        }
    }
    for label in labels {
        let pattern = format!(
            r"(?i)\b{}\b\s*[:=\-]?\s*(?:USD|EUR|GBP|CHF|INR)?\s*[\$€£₹]?\s*(-?\d[\d,]*(?:\.\d+)?)",
            regex::escape(&label)
        );
        if let Ok(re) = Regex::new(&pattern) {
            let mut vals: Vec<f64> = Vec::new();
            for cap in re.captures_iter(full_text) {
                if let Some(m) = cap.get(1) {
                    if let Ok(n) = m.as_str().replace(',', "").parse::<f64>() {
                        if n.is_finite() {
                            vals.push(n);
                        }
                    }
                }
            }
            if vals.iter().any(|&v| (v - claimed).abs() > 1e-4) {
                return true;
            }
            if vals.len() >= 2 {
                let first = vals[0];
                if vals.iter().any(|&v| (v - first).abs() > 1e-4) {
                    return true;
                }
            }
        }
    }
    false
}

fn sanitize_fact_col_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_us = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "col".to_owned()
    } else {
        out
    }
}

fn compute_table_facts(table: &StoredTable, numeric_cols: &[bool]) -> Map<String, Value> {
    let mut facts = Map::new();
    facts.insert(
        format!("{}.count", table.id),
        Value::String(table.rows.len().to_string()),
    );

    for (c_idx, is_num) in numeric_cols.iter().enumerate() {
        if !*is_num {
            continue;
        }
        let col_name = table
            .headers
            .get(c_idx)
            .map(|h| sanitize_fact_col_name(h))
            .unwrap_or_else(|| format!("col_{c_idx}"));

        let mut sum = 0.0f64;
        let mut min: Option<f64> = None;
        let mut max: Option<f64> = None;
        let mut verified_count = 0usize;
        let mut incomplete = false;

        for row in &table.rows {
            let Some(cell) = row.get(c_idx) else {
                incomplete = true;
                continue;
            };
            if !cell.verified {
                incomplete = true;
                continue;
            }
            let num = match &cell.value {
                TableCellValue::Number(n) => Some(*n),
                TableCellValue::Text(s) => parse_numeric_claim(s),
                _ => None,
            };
            if let Some(n) = num {
                sum += n;
                min = Some(min.map_or(n, |cur| cur.min(n)));
                max = Some(max.map_or(n, |cur| cur.max(n)));
                verified_count += 1;
            }
        }

        facts.insert(
            format!("{}.sum.{col_name}", table.id),
            Value::String(format_compact_number(sum)),
        );
        if verified_count > 0 {
            if let Some(mn) = min {
                facts.insert(
                    format!("{}.min.{col_name}", table.id),
                    Value::String(format_compact_number(mn)),
                );
            }
            if let Some(mx) = max {
                facts.insert(
                    format!("{}.max.{col_name}", table.id),
                    Value::String(format_compact_number(mx)),
                );
            }
        }
        if incomplete {
            facts.insert(
                format!("{}.sum.{col_name}.complete", table.id),
                Value::Bool(false),
            );
        }
    }
    facts
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableToXlsxArgs {
    table: String,
    #[serde(default)]
    sheet_name: Option<String>,
    #[serde(default)]
    file_stem: Option<String>,
    #[serde(default = "default_true")]
    add_totals: bool,
}

async fn preview_table_to_xlsx(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
    doc_ctx: Option<&DocToolCtx<'_>>,
) -> RingResult<PreviewOutcome> {
    let parsed: TableToXlsxArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let stored = ctx
        .schema_ctx
        .tables
        .get(&parsed.table)
        .ok_or_else(|| {
            RingError::not_found("not_found", format!("table '{}' not found", parsed.table))
        })?
        .clone();

    let dctx = doc_ctx
        .ok_or_else(|| RingError::new("unavailable", "document tool context unavailable"))?;
    let deps = dctx
        .tool_deps
        .ok_or_else(|| RingError::new("unavailable", "daemon tool dependencies unavailable"))?;
    let artifacts_ref = mail_ctx
        .and_then(|m| m.artifacts)
        .unwrap_or(deps.artifacts.as_ref());
    let office = deps.office.clone();

    let mut rows: Vec<Vec<Value>> = stored
        .rows
        .iter()
        .map(|r| r.iter().map(StoredCell::to_xlsx_value).collect())
        .collect();

    if parsed.add_totals && !stored.rows.is_empty() && !stored.headers.is_empty() {
        let mut total_row: Vec<Value> = vec![Value::String(String::new()); stored.headers.len()];
        let mut any_total = false;
        for (col_idx, cell_slot) in total_row.iter_mut().enumerate().take(stored.headers.len()) {
            let mut sum = 0.0f64;
            let mut count = 0usize;
            let mut non_numeric_verified = false;
            for r in &stored.rows {
                if let Some(cell) = r.get(col_idx) {
                    if !cell.verified {
                        continue;
                    }
                    match &cell.value {
                        TableCellValue::Number(n) => {
                            sum += *n;
                            count += 1;
                        }
                        TableCellValue::Empty => {}
                        _ => {
                            non_numeric_verified = true;
                            break;
                        }
                    }
                }
            }
            if !non_numeric_verified && count > 0 {
                *cell_slot = json!(sum);
                any_total = true;
            }
        }
        if any_total {
            if total_row[0] == Value::String(String::new()) {
                total_row[0] = Value::String("TOTAL".to_owned());
            }
            rows.push(total_row);
        }
    }

    let raw_sheet = parsed
        .sheet_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&stored.name);
    let sheet_name: String = raw_sheet
        .chars()
        .map(|c| {
            if matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']') {
                '_'
            } else {
                c
            }
        })
        .take(31)
        .collect();
    let sheet_name = if sheet_name.trim().is_empty() {
        "Table".to_owned()
    } else {
        sheet_name
    };
    let stem = parsed
        .file_stem
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&sheet_name)
        .to_owned();
    let row_count = rows.len();
    let spec = XlsxSpec {
        sheet_name,
        headers: stored.headers.clone(),
        rows,
        chart: None,
    };

    let (assigned_id, out_path) = artifacts_ref
        .allocate_output_path(&stem, "xlsx")
        .map_err(RingError::from)?;
    let raw_art: Artifact = tokio::task::spawn_blocking(move || -> RingResult<Artifact> {
        office.write_xlsx(&spec, &out_path).map_err(RingError::from)
    })
    .await
    .map_err(|e| RingError::internal(format!("table_to_xlsx join error: {e}")))??;
    let artifact = artifacts_ref
        .register_for_owner(raw_art, Some(assigned_id), Some(ctx.user_id))
        .map_err(RingError::from)?;

    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "artifact_id": artifact.id,
            "rows": row_count,
            "path": format!("artifact:/{}", artifact.id),
            "created_artifacts": [artifact],
        }),
        taint_added: Vec::new(),
    })
}

/// Extract an embedded `artifact:/<id>`, `artifacts/<rel>`, virtual path (`root:/...`),
/// file handle (`f1`), or document filename from prose emitted by small models.
pub(crate) fn extract_artifact_or_doc_ref(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(re) = Regex::new(r"artifact:/([A-Za-z0-9_.-]+)") {
        if let Some(m) = re.find(trimmed) {
            return Some(m.as_str().to_owned());
        }
    }
    if let Ok(re) = Regex::new(r"(?i)artifacts(?::)?[/\\]([A-Za-z0-9_.\-/\\]+)") {
        if let Some(caps) = re.captures(trimmed) {
            let rel = caps[1]
                .replace('\\', "/")
                .trim_end_matches(|c: char| {
                    matches!(c, '.' | ',' | ';' | ':' | ')' | ']' | '"' | '\'')
                })
                .to_owned();
            return Some(format!("artifacts:/{rel}"));
        }
    }
    if let Ok(re) = Regex::new(
        r"\b(downloads|desktop|documents|workspace):/([^\s\x22'`<>]+)",
    ) {
        if let Some(m) = re.find(trimmed) {
            let cleaned = m
                .as_str()
                .trim_end_matches(['.', ',', ';', ':', ')', ']', '"', '\'']);
            return Some(cleaned.to_owned());
        }
    }
    None
}

/// Normalize requested stem/ext matching against stored artifact names (e.g. `chain_check.docx` -> `chain_check_docx_bee866b3.docx`).
fn artifact_name_matches_query(stored_path: &str, query_rel: &str) -> bool {
    let stored_rel = stored_path
        .strip_prefix("artifacts/")
        .unwrap_or(stored_path)
        .trim_start_matches('/');
    let q_rel = query_rel.trim_start_matches('/');
    if stored_rel.eq_ignore_ascii_case(q_rel) {
        return true;
    }
    let stored_name = Path::new(stored_rel)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(stored_rel)
        .to_ascii_lowercase();
    let query_name = Path::new(q_rel)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(q_rel)
        .to_ascii_lowercase();
    if stored_name == query_name {
        return true;
    }
    let (q_stem, q_ext) = match query_name.rsplit_once('.') {
        Some((s, e)) => (s, Some(e)),
        None => (query_name.as_str(), None),
    };
    let (s_stem, s_ext) = match stored_name.rsplit_once('.') {
        Some((s, e)) => (s, Some(e)),
        None => (stored_name.as_str(), None),
    };
    !q_stem.is_empty()
        && s_stem.starts_with(q_stem)
        && (q_ext.is_none() || q_ext == s_ext)
}

/// Fix2/P2: resolve an `artifact:/<id>` file reference against the run's
/// artifact registry (one choke point for read/extract tools).
///
/// Returns `Ok(None)` when `spec` is not an artifact URI. Known run
/// artifacts resolve to `(bytes, display_name)`. Unknown ids, artifacts
/// outside this run's membership, or a missing registry are hard
/// `invalid_input` errors — never `root 'artifact' is not available`.
fn resolve_artifact_bytes(
    spec: &str,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<Option<(Vec<u8>, String)>> {
    let extracted_buf = extract_artifact_or_doc_ref(spec);
    let candidate = extracted_buf.as_deref().unwrap_or(spec).trim();
    if let Some(art_id) = candidate.strip_prefix("artifact:/") {
        let art_id = art_id.trim();
        if art_id.is_empty() {
            return Err(RingError::invalid_input(format!(
                "invalid artifact reference '{spec}'"
            )));
        }
        let Some(mctx) = mail_ctx else {
            return Err(RingError::invalid_input(format!(
                "artifact '{spec}' cannot be resolved without an artifact registry"
            )));
        };
        if !mctx
            .run_artifacts
            .iter()
            .any(|a| a == art_id || a == candidate || a == spec)
        {
            return Err(RingError::invalid_input(format!(
                "artifact '{spec}' is not part of this run"
            )));
        }
        let registry = mctx.artifacts.ok_or_else(|| {
            RingError::invalid_input(format!("artifact registry unavailable for '{spec}'"))
        })?;
        let loaded = registry
            .get_bytes(art_id)
            .map_err(RingError::from)?
            .ok_or_else(|| RingError::invalid_input(format!("unknown artifact '{spec}'")))?;
        let name = Path::new(&loaded.metadata.path)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(art_id)
            .to_owned();
        return Ok(Some((loaded.bytes, name)));
    }
    if let Some(rel) = candidate
        .strip_prefix("artifacts:/")
        .or_else(|| candidate.strip_prefix("artifacts/"))
        .or_else(|| candidate.strip_prefix("artifacts\\"))
    {
        let rel = rel.replace('\\', "/");
        let rel = rel.trim().trim_start_matches('/');
        if rel.is_empty() {
            return Err(RingError::invalid_input(format!(
                "invalid artifact reference '{spec}'"
            )));
        }
        let Some(mctx) = mail_ctx else {
            return Err(RingError::invalid_input(format!(
                "artifact '{spec}' cannot be resolved without an artifact registry"
            )));
        };
        let registry = mctx.artifacts.ok_or_else(|| {
            RingError::invalid_input(format!("artifact registry unavailable for '{spec}'"))
        })?;
        for raw_id in mctx.run_artifacts {
            let art_id = raw_id.strip_prefix("artifact:/").unwrap_or(raw_id).trim();
            if let Some(loaded) = registry.get_bytes(art_id).map_err(RingError::from)? {
                if artifact_name_matches_query(&loaded.metadata.path, rel) {
                    let name = Path::new(&loaded.metadata.path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(art_id)
                        .to_owned();
                    return Ok(Some((loaded.bytes, name)));
                }
            }
        }
        return Err(RingError::invalid_input(format!(
            "artifact '{spec}' is not part of this run"
        )));
    }
    Ok(None)
}

/// Load document bytes for `read_document` / `extract_table` / `extract_fields`.
///
/// Artifact references (literal `artifact:/<id>` strings *or* file handles
/// whose recorded path is an artifact URI) resolve via the registry;
/// everything else follows the normal handle/vpath/host path.
async fn load_document_bytes(
    raw: &Value,
    ctx: &ToolRunCtx<'_>,
    mail_ctx: Option<&MailToolCtx<'_>>,
) -> RingResult<(Vec<u8>, String, String)> {
    if let Some(spec) = raw.as_str() {
        if let Some((bytes, name)) = resolve_artifact_bytes(spec.trim(), mail_ctx)? {
            return Ok((bytes, name, spec.trim().to_owned()));
        }
    }
    let vp = match resolve_file_or_unique_name(raw, ctx) {
        Ok((_, vp)) => vp,
        Err(err) => find_file_by_name(raw, ctx, err).await?,
    };
    if matches!(vp.root(), "artifact" | "artifacts") {
        if let Some((bytes, name)) = resolve_artifact_bytes(vp.as_str(), mail_ctx)? {
            return Ok((bytes, name, vp.as_str().to_owned()));
        }
        return Err(RingError::invalid_input(format!(
            "artifact '{vp}' cannot be resolved without an artifact registry"
        )));
    }
    ensure_source_pinned(&vp, ctx)?;
    match ctx.host.read(&vp, READ_DOCUMENT_MAX_BYTES).await {
        Ok(bytes) => {
            let name = vp.file_name().unwrap_or(vp.as_str()).to_owned();
            Ok((bytes, name, vp.as_str().to_owned()))
        }
        Err(err) => {
            if !matches!(ctx.host.stat(&vp).await, Ok(None)) {
                return Err(err);
            }
            let vp = find_file_by_name(raw, ctx, err).await?;
            ensure_source_pinned(&vp, ctx)?;
            let bytes = ctx.host.read(&vp, READ_DOCUMENT_MAX_BYTES).await?;
            let name = vp.file_name().unwrap_or(vp.as_str()).to_owned();
            Ok((bytes, name, vp.as_str().to_owned()))
        }
    }
}

fn ensure_source_pinned(vp: &VPath, ctx: &ToolRunCtx<'_>) -> RingResult<()> {
    let pins = &ctx.pins.source_root;
    if !pins.is_empty() && !pins.iter().any(|p| vpath_matches_pin(vp, p)) {
        return Err(RingError::pin_violation(format!(
            "source '{vp}' is outside pinned source_root"
        )));
    }
    Ok(())
}

/// The model often knows only the file's name. Find it in the allowed folders, or say
/// clearly where we looked. `original` is returned when `raw` holds no file name.
async fn find_file_by_name(
    raw: &Value,
    ctx: &ToolRunCtx<'_>,
    original: RingError,
) -> RingResult<VPath> {
    let given = raw.as_str().unwrap_or_default().trim();
    let name = given
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or_default()
        .trim();
    let blocked = matches!(original.code, "pin_violation" | "policy_denied");
    if blocked || !name.contains('.') || original.message.starts_with("ambiguous") {
        return Err(original);
    }
    let roots = ctx.roots.available_names();
    let mut found: Vec<VPath> = Vec::new();
    // A Desktop inside Documents shows the same file under both folders.
    let same_file = |a: &VPath, b: &VPath| {
        a == b
            || matches!((ctx.roots.resolve_read(a), ctx.roots.resolve_read(b)), (Ok(a), Ok(b)) if a == b)
    };
    for root in &roots {
        let query: SearchQuery = serde_json::from_value(json!({
            "root": VPath::from_parts(root, "")?,
            "name_contains": name,
            "limit": 20,
        }))
        .map_err(|e| RingError::internal(e.to_string()))?;
        if let Ok(outcome) = ctx.host.search(&query).await {
            for file in outcome.files {
                if !file.is_dir
                    && file.name.eq_ignore_ascii_case(name)
                    && ensure_source_pinned(&file.path, ctx).is_ok()
                    && !found.iter().any(|known| same_file(known, &file.path))
                {
                    found.push(file.path);
                }
            }
        }
    }
    let paths: Vec<&str> = found.iter().map(VPath::as_str).collect();
    // A full disk path names one exact file: offer the match, never swap it silently.
    let exact_disk_path = given.as_bytes().get(1) == Some(&b':') || given.starts_with('\\');
    match found.as_slice() {
        [only] if !exact_disk_path => Ok(only.clone()),
        [] => Err(RingError::not_found(
            "not_found",
            format!(
                "there is no file named '{name}' in the folders you can use ({})",
                roots.join(", ")
            ),
        )),
        _ => Err(RingError::not_found(
            "not_found",
            format!(
                "'{given}' cannot be opened, but this name exists at: {}",
                paths.join(", ")
            ),
        )),
    }
}

fn resolve_file_or_unique_name(raw: &Value, ctx: &ToolRunCtx<'_>) -> RingResult<(String, VPath)> {
    match serde_json::from_value::<FileRef>(raw.clone()) {
        Ok(fref) => resolve_file_ref(&fref, ctx),
        Err(orig_err) => {
            if let Some(raw_str) = raw.as_str() {
                if let Some(found) = resolve_unique_handle_by_name(raw_str, ctx)? {
                    return Ok(found);
                }
            }
            Err(RingError::invalid_input(orig_err.to_string()))
        }
    }
}

fn resolve_unique_handle_by_name(
    raw_query: &str,
    ctx: &ToolRunCtx<'_>,
) -> RingResult<Option<(String, VPath)>> {
    let raw_query = raw_query.trim();
    if raw_query.is_empty() || raw_query.contains(":/") {
        return Ok(None);
    }
    let q_low = raw_query.to_ascii_lowercase();
    let exact: Vec<(String, VPath)> = ctx
        .schema_ctx
        .handles
        .iter()
        .filter(|(_, rec)| !rec.is_dir && rec.name.eq_ignore_ascii_case(raw_query))
        .map(|(h, rec)| (h.clone(), rec.path.clone()))
        .collect();
    if exact.len() == 1 {
        return Ok(Some(exact.into_iter().next().unwrap()));
    }
    if exact.len() > 1 {
        let paths: Vec<&str> = exact.iter().map(|(_, p)| p.as_str()).collect();
        return Err(RingError::invalid_input(format!(
            "ambiguous filename '{raw_query}'; matches: {}",
            paths.join(", ")
        )));
    }
    let partial: Vec<(String, VPath)> = ctx
        .schema_ctx
        .handles
        .iter()
        .filter(|(_, rec)| !rec.is_dir && rec.name.to_ascii_lowercase().contains(&q_low))
        .map(|(h, rec)| (h.clone(), rec.path.clone()))
        .collect();
    if partial.len() == 1 {
        return Ok(Some(partial.into_iter().next().unwrap()));
    }
    if partial.len() > 1 {
        let paths: Vec<&str> = partial.iter().map(|(_, p)| p.as_str()).collect();
        return Err(RingError::invalid_input(format!(
            "ambiguous filename '{raw_query}'; matches: {}",
            paths.join(", ")
        )));
    }
    Ok(None)
}

fn schema_runs_list(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "status": { "enum": ["running", "waiting_approval", "interrupted", "completed", "partial", "failed", "cancelled"] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
        }
    })
}

fn schema_daemon_status(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {}
    })
}

fn schema_run_cancel(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "run_id": { "type": "string", "maxLength": 40 },
            "reason": { "type": "string", "maxLength": 160 }
        }
    })
}

fn schema_run_resume(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "run_id": { "type": "string", "maxLength": 40 }
        }
    })
}

fn schema_telemetry_query(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "scope_id": { "type": "string", "maxLength": 80 },
            "query": { "type": "string", "maxLength": 160 },
            "metric_key": { "type": "string", "maxLength": 80 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
        }
    })
}

fn schema_telemetry_record(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["scope_id", "source", "metric_key", "metric_val", "summary"],
        "additionalProperties": false,
        "properties": {
            "scope_id": { "type": "string", "minLength": 1, "maxLength": 80 },
            "source": { "type": "string", "minLength": 1, "maxLength": 80 },
            "event_time": { "type": "string", "maxLength": 40 },
            "metric_key": { "type": "string", "minLength": 1, "maxLength": 80 },
            "metric_val": { "type": "string", "maxLength": 80 },
            "tags": { "type": "string", "maxLength": 160 },
            "summary": { "type": "string", "minLength": 1, "maxLength": 400 },
            "raw_json": { "type": "string", "maxLength": 2000 }
        }
    })
}

async fn preview_runs_list(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RunsListArgs {
        #[serde(default)]
        status: Option<String>,
        #[serde(default = "default_runs_limit")]
        limit: usize,
    }
    fn default_runs_limit() -> usize {
        15
    }
    let parsed: RunsListArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let status = match parsed.status.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(RunStatus::from_db(s.trim())?),
        _ => None,
    };
    let runs = ctx
        .store
        .list_runs(ctx.user_id, status, parsed.limit.clamp(1, 50))?;
    let threads = ctx.store.list_threads(ctx.user_id, 20)?;
    let rows_md: Vec<String> = runs
        .iter()
        .take(10)
        .map(|r| {
            let prompt_clip: String = r.prompt.chars().take(48).collect();
            format!(
                "| `{}` | `{}` | {} | {} |",
                r.run_id,
                r.status.as_str(),
                r.thread_id.as_deref().unwrap_or("-"),
                prompt_clip.replace('|', "/")
            )
        })
        .collect();
    let summary = if runs.is_empty() {
        "No runs recorded yet.".to_owned()
    } else {
        format!(
            "| Run ID | Status | Thread | Prompt |\n|---|---|---|---|\n{}",
            rows_md.join("\n")
        )
    };
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "count": runs.len(),
            "runs": runs,
            "threads": threads,
            "summary": summary,
        }),
        taint_added: Vec::new(),
    })
}

async fn preview_daemon_status(
    _args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    let threads = ctx.store.list_threads(ctx.user_id, 50)?;
    let active_threads: Vec<&str> = threads
        .iter()
        .filter(|t| t.active_run_id.is_some())
        .map(|t| t.thread_id.as_str())
        .collect();
    let waiting_count = threads.iter().filter(|t| t.waiting_approval).count();
    let roots = ctx.roots.available_names();
    let summary = format!(
        "Ring daemon online. Configured roots: {}. Active threads: {}, waiting approval: {}.",
        roots.join(", "),
        active_threads.len(),
        waiting_count
    );
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "roots": roots,
            "active_threads": active_threads,
            "waiting_approval_count": waiting_count,
            "summary": summary,
        }),
        taint_added: Vec::new(),
    })
}

async fn preview_run_control(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
    kind: RunControlKind,
) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RunControlArgs {
        #[serde(default)]
        run_id: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    }
    let parsed: RunControlArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;

    let target_run_id = if let Some(rid) = parsed
        .run_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let row = ctx.store.get_run(rid)?.ok_or_else(|| {
            RingError::not_found("run_not_found", format!("run '{rid}' not found"))
        })?;
        if row.user_id != ctx.user_id {
            return Err(RingError::policy_denied("run belongs to another user"));
        }
        rid.to_owned()
    } else {
        let wanted = match kind {
            RunControlKind::Cancel => None,
            RunControlKind::Resume => Some(RunStatus::Interrupted),
        };
        let runs = ctx.store.list_runs(ctx.user_id, wanted, 20)?;
        runs.into_iter()
            .find(|r| {
                r.run_id != ctx.run_id
                    && match kind {
                        RunControlKind::Cancel => {
                            matches!(
                                r.status,
                                RunStatus::Running
                                    | RunStatus::WaitingApproval
                                    | RunStatus::Interrupted
                            )
                        }
                        RunControlKind::Resume => r.status == RunStatus::Interrupted,
                    }
            })
            .map(|r| r.run_id)
            .ok_or_else(|| {
                RingError::not_found("run_not_found", "no matching target run found for user")
            })?
    };

    let verb = match kind {
        RunControlKind::Cancel => "cancel",
        RunControlKind::Resume => "resume",
    };
    let preview = json!({
        "kind": "step",
        "tool": if matches!(kind, RunControlKind::Cancel) { "run_cancel" } else { "run_resume" },
        "action": format!("{verb} run {target_run_id}"),
        "target_run_id": target_run_id,
    });
    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::RunControl {
            kind,
            target_run_id,
            reason: parsed.reason,
        }),
    })
}

async fn preview_telemetry_query(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TelemetryQueryArgs {
        #[serde(default)]
        scope_id: Option<String>,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        metric_key: Option<String>,
        #[serde(default = "default_tel_limit")]
        limit: usize,
    }
    fn default_tel_limit() -> usize {
        25
    }
    let parsed: TelemetryQueryArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let items = ctx.store.query_telemetry(
        ctx.user_id,
        parsed.scope_id.as_deref(),
        parsed.query.as_deref(),
        parsed.metric_key.as_deref(),
        parsed.limit.clamp(1, 100),
    )?;
    let summary = if items.is_empty() {
        "No matching scoped telemetry entries found.".to_owned()
    } else {
        let rows_md: Vec<String> = items
            .iter()
            .take(15)
            .map(|e| {
                format!(
                    "| {} | `{}` | `{}` | {} | {} |",
                    e.event_time,
                    e.scope_id,
                    e.metric_key,
                    e.metric_val,
                    e.summary.replace('|', "/")
                )
            })
            .collect();
        format!(
            "Found {} telemetry entries:\n\n| Time | Scope | Metric | Value | Summary |\n|---|---|---|---|---|\n{}",
            items.len(),
            rows_md.join("\n")
        )
    };
    let scope_ref = parsed.scope_id.unwrap_or_else(|| "all".to_owned());
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "count": items.len(),
            "items": items,
            "summary": summary,
        }),
        taint_added: vec![Taint {
            level: TaintLevel::Content,
            source: TaintSource::Kb,
            source_ref: format!("telemetry:{scope_ref}"),
            step_id: ctx.step_id.to_owned(),
        }],
    })
}

async fn preview_telemetry_record(
    args: Value,
    _ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    let input: InsertTelemetryInput =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let preview = json!({
        "kind": "step",
        "tool": "telemetry_record",
        "scope_id": input.scope_id,
        "metric_key": input.metric_key,
        "metric_val": input.metric_val,
        "summary": input.summary,
    });
    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::TelemetryRecord { input }),
    })
}

fn schema_company_search(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["query"],
        "additionalProperties": false,
        "properties": {
            "query": { "type": "string", "minLength": 1, "maxLength": 200 },
            "scope": { "type": "string", "maxLength": 64 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
        }
    })
}

fn schema_series_query(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "entity": { "type": "string", "maxLength": 64 },
            "metric": { "type": "string", "maxLength": 64 },
            "scope": { "type": "string", "maxLength": 64 },
            "from_ts": { "type": "string", "maxLength": 40 },
            "to_ts": { "type": "string", "maxLength": 40 },
            "agg": { "type": "string", "enum": ["raw", "hourly", "sum", "avg", "min", "max", "count"] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
        }
    })
}

fn schema_facts_at(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["subject"],
        "additionalProperties": false,
        "properties": {
            "subject": { "type": "string", "minLength": 1, "maxLength": 120 },
            "date": { "type": "string", "maxLength": 40 },
            "predicate": { "type": "string", "maxLength": 64 },
            "scope": { "type": "string", "maxLength": 64 }
        }
    })
}

fn schema_entity_history(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["entity"],
        "additionalProperties": false,
        "properties": {
            "entity": { "type": "string", "minLength": 1, "maxLength": 120 },
            "scope": { "type": "string", "maxLength": 64 },
            "from_ts": { "type": "string", "maxLength": 40 },
            "to_ts": { "type": "string", "maxLength": 40 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
        }
    })
}

fn schema_brief_ask(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": [],
        "additionalProperties": false,
        "properties": {
            "date": { "type": "string", "maxLength": 40 },
            "scope": { "type": "string", "maxLength": 64 }
        }
    })
}

fn schema_compare_periods(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["metric", "period_a_from", "period_a_to", "period_b_from", "period_b_to"],
        "additionalProperties": false,
        "properties": {
            "entity": { "type": "string", "maxLength": 64 },
            "metric": { "type": "string", "minLength": 1, "maxLength": 64 },
            "scope": { "type": "string", "maxLength": 64 },
            "period_a_from": { "type": "string", "maxLength": 40 },
            "period_a_to": { "type": "string", "maxLength": 40 },
            "period_b_from": { "type": "string", "maxLength": 40 },
            "period_b_to": { "type": "string", "maxLength": 40 }
        }
    })
}

fn schema_check_back(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["when", "note"],
        "additionalProperties": false,
        "properties": {
            "when": { "type": "string", "description": "RFC3339 timestamp or interval (e.g. 'every 30m') for the one-shot follow-up" },
            "note": { "type": "string", "description": "Short reminder note describing what to check back on" },
            "bot_id": { "type": "string", "description": "Coworker bot id (defaults to current bot or lead)" },
            "recipe_id": { "type": "string", "description": "Recipe id (defaults to answer_only)" }
        }
    })
}

fn schema_routine_create(_ctx: &SchemaCtx) -> Value {
    json!({
        "type": "object",
        "required": ["title_sentence", "schedule"],
        "additionalProperties": false,
        "properties": {
            "bot_id": { "type": "string", "description": "Assigned coworker bot id" },
            "title_sentence": { "type": "string", "description": "Plain-English sentence describing what the routine does" },
            "trigger_kind": { "type": "string", "enum": ["schedule", "watch"] },
            "schedule": { "type": "string", "description": "Schedule like 'weekdays 08:00', 'daily 23:30', or 'every 30m'" },
            "recipe_id": { "type": "string", "description": "Recipe id to run" },
            "slots_json": { "type": "string" },
            "mode": { "type": "string", "enum": ["watch", "tell", "act"] },
            "quiet_hours": { "type": "string" },
            "missed_policy": { "type": "string", "enum": ["skip", "run_once", "catch_up"] },
            "overlap_policy": { "type": "string", "enum": ["skip", "wait", "queue", "replace"] },
            "run_location": { "type": "string", "enum": ["thread", "main"] },
            "until_at": { "type": "string" }
        }
    })
}

async fn preview_check_back(args: Value, ctx: &mut ToolRunCtx<'_>) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CheckBackArgs {
        when: String,
        note: String,
        #[serde(default)]
        bot_id: Option<String>,
        #[serde(default)]
        recipe_id: Option<String>,
    }
    let parsed: CheckBackArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let note = parsed.note.trim();
    if note.is_empty() {
        return Err(RingError::invalid_input(
            "check_back note must not be empty",
        ));
    }
    let now = now_utc_rfc3339();
    let target_at = normalize_check_back_when(&parsed.when, &now)?;
    let bot_id = parsed
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| ctx.bot_id.clone())
        .unwrap_or_else(|| "lead".to_owned());
    let recipe_id = parsed
        .recipe_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("answer_only")
        .to_owned();
    let input = CreateRoutineInput {
        user_id: ctx.user_id.to_owned(),
        bot_id,
        title_sentence: note.to_owned(),
        trigger_kind: "check_back".to_owned(),
        schedule: target_at.clone(),
        recipe_id,
        slots_json: "{}".to_owned(),
        mode: "tell".to_owned(),
        watch_query_json: "{}".to_owned(),
        quiet_hours: String::new(),
        missed_policy: RoutineMissedPolicy::RunOnce,
        overlap_policy: RoutineOverlapPolicy::Skip,
        run_location: RoutineRunLocation::Thread,
        until_at: None,
        next_run_at: Some(target_at.clone()),
        created_from_run_id: Some(ctx.run_id.to_owned()),
        thread_id: ctx.thread_id.map(str::to_owned),
    };
    if ctx.has_content_taint {
        let preview = json!({
            "kind": "routine",
            "tool": "check_back",
            "what": input.title_sentence,
            "when": target_at,
            "mode": input.mode,
            "until": "one-shot check back",
            "summary": format!("What: {} | When: {} | Mode: tell (requires approval after untrusted content)", input.title_sentence, target_at),
        });
        return Ok(PreviewOutcome::Approval {
            preview,
            prepared: Box::new(PreparedAction::RoutineCreate { input }),
        });
    }
    let routine = ctx.store.insert_routine(&input)?;
    Ok(PreviewOutcome::Result {
        value: json!({
            "ok": true,
            "routine_id": routine.id,
            "when": target_at,
            "note": routine.title_sentence,
            "summary": format!("Scheduled one-shot check back '{}' at {}.", routine.title_sentence, target_at),
        }),
        taint_added: Vec::new(),
    })
}

async fn preview_routine_create(
    args: Value,
    ctx: &mut ToolRunCtx<'_>,
) -> RingResult<PreviewOutcome> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RoutineCreateArgs {
        #[serde(default)]
        bot_id: Option<String>,
        title_sentence: String,
        #[serde(default)]
        trigger_kind: Option<String>,
        schedule: String,
        #[serde(default)]
        recipe_id: Option<String>,
        #[serde(default)]
        slots_json: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        quiet_hours: Option<String>,
        #[serde(default)]
        missed_policy: Option<String>,
        #[serde(default)]
        overlap_policy: Option<String>,
        #[serde(default)]
        run_location: Option<String>,
        #[serde(default)]
        until_at: Option<String>,
    }
    let parsed: RoutineCreateArgs =
        serde_json::from_value(args).map_err(|e| RingError::invalid_input(e.to_string()))?;
    let title = parsed.title_sentence.trim().to_owned();
    let schedule = parsed.schedule.trim().to_owned();
    if title.is_empty() {
        return Err(RingError::invalid_input("title_sentence must not be empty"));
    }
    parse_routine_schedule(&schedule)?;
    let mode = parsed
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tell")
        .to_ascii_lowercase();
    if !matches!(mode.as_str(), "watch" | "tell" | "act") {
        return Err(RingError::invalid_input(format!(
            "invalid routine mode '{mode}'"
        )));
    }
    let trigger_kind = parsed
        .trigger_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("schedule")
        .to_ascii_lowercase();
    let missed = parsed
        .missed_policy
        .as_deref()
        .map(RoutineMissedPolicy::parse)
        .transpose()?
        .unwrap_or_default();
    let overlap = parsed
        .overlap_policy
        .as_deref()
        .map(RoutineOverlapPolicy::parse)
        .transpose()?
        .unwrap_or_default();
    let run_location = parsed
        .run_location
        .as_deref()
        .map(RoutineRunLocation::parse)
        .transpose()?
        .unwrap_or_default();
    let bot_id = parsed
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| ctx.bot_id.clone())
        .unwrap_or_else(|| "analyst".to_owned());
    let recipe_id = parsed
        .recipe_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("answer_only")
        .to_owned();
    let until_at = parsed
        .until_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let until_label = until_at.clone().unwrap_or_else(|| "no end date".to_owned());
    let input = CreateRoutineInput {
        user_id: ctx.user_id.to_owned(),
        bot_id,
        title_sentence: title.clone(),
        trigger_kind,
        schedule: schedule.clone(),
        recipe_id,
        slots_json: parsed.slots_json.unwrap_or_else(|| "{}".to_owned()),
        mode: mode.clone(),
        watch_query_json: "{}".to_owned(),
        quiet_hours: parsed.quiet_hours.unwrap_or_default(),
        missed_policy: missed,
        overlap_policy: overlap,
        run_location,
        until_at,
        next_run_at: None,
        created_from_run_id: Some(ctx.run_id.to_owned()),
        thread_id: ctx.thread_id.map(str::to_owned),
    };
    let preview = json!({
        "kind": "routine",
        "tool": "routine_create",
        "what": title,
        "when": schedule,
        "mode": mode,
        "until": until_label,
        "summary": format!("What: {} | When: {} | Mode: {} | Until: {}", title, schedule, mode, until_label),
    });
    Ok(PreviewOutcome::Approval {
        preview,
        prepared: Box::new(PreparedAction::RoutineCreate { input }),
    })
}

#[cfg(test)]
mod artifact_extract_tests {
    use super::*;
    use crate::artifacts::ArtifactRegistry;
    use crate::ring::extract::PlainTextExtractor;
    use crate::ring::roots::RingRoots;
    use crate::ring::LocalFileHost;
    use sovereign_types::{Artifact, ArtifactKind};

    #[tokio::test]
    async fn preview_read_document_extracts_artifact_uri_from_gemma_prose() {
        let dir = std::env::temp_dir().join(format!(
            "maos_tools_art_extract_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        let registry = ArtifactRegistry::open(&data).unwrap();
        let art_file = registry
            .artifacts_dir()
            .join("Weekly_Operations_Brief_acd20b87.txt");
        std::fs::write(&art_file, b"Status nominal").unwrap();
        let digest = hex::encode(Sha256::digest(b"Status nominal"));
        let art = registry
            .register_for_owner(
                Artifact {
                    id: String::new(),
                    kind: ArtifactKind::Text,
                    path: art_file.to_string_lossy().into_owned(),
                    sha256: digest,
                    owner_user_id: None,
                },
                Some("art_docx_acd20b872c".to_owned()),
                Some("usr_test"),
            )
            .unwrap();

        let roots =
            RingRoots::from_config(&BTreeMap::new(), &ws, std::slice::from_ref(&data)).unwrap();
        let host = LocalFileHost::new(roots.clone(), data.join("quarantine"));
        let store = RingStore::open(data.join("ring").join("ring.sqlite")).unwrap();
        let mut sctx = SchemaCtx::new();
        let pins = PlanPins::default();
        let mut tctx = ToolRunCtx {
            host: &host,
            roots: &roots,
            store: &store,
            pins: &pins,
            schema_ctx: &mut sctx,
            run_id: "rr_art_prose",
            step_id: "s1",
            user_id: "usr_test",
            has_content_taint: false,
            bot_id: None,
            thread_id: None,
        };
        let run_artifacts = vec![art.id.clone()];
        let mail_cfg = MailPolicyConfig::default();
        let facts = BTreeMap::new();
        let mctx = MailToolCtx {
            mail_config: &mail_cfg,
            mail_transport: None,
            mail_reader: None,
            artifacts: Some(&registry),
            run_artifacts: &run_artifacts,
            user_attachments: &[],
            evidence: "",
            facts: &facts,
        };
        let extractor = PlainTextExtractor;
        let dctx = DocToolCtx {
            extractor: Some(&extractor),
            tool_deps: None,
            allow_vision: false,
            caller: None,
        };

        // Exact screenshot-5 Gemma failure input: prose wrapping artifact:/<id>
        let out = preview_read_document(
            json!({
                "file": "The artifact:/art_docx_acd20b872c is a .docx file, which can be read using the read_document tool."
            }),
            &mut tctx,
            Some(&mctx),
            Some(&dctx),
        )
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        let outcome =
            out.expect("read_document must extract artifact:/... from prose instead of failing");
        match outcome {
            PreviewOutcome::Result { value, .. } => {
                assert!(value["text"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Status nominal"));
            }
            _ => panic!("expected PreviewOutcome::Result"),
        }
    }

    #[tokio::test]
    async fn artifact_plural_and_singular_never_leak_root_unavailable() {
        let dir = std::env::temp_dir().join(format!(
            "maos_tools_art_plural_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        let registry = ArtifactRegistry::open(&data).unwrap();
        let art_file = registry
            .artifacts_dir()
            .join("chain_check_docx_90484f41.txt");
        std::fs::write(&art_file, b"Chain verified").unwrap();
        let digest = hex::encode(Sha256::digest(b"Chain verified"));
        let art = registry
            .register_for_owner(
                Artifact {
                    id: String::new(),
                    kind: ArtifactKind::Text,
                    path: art_file.to_string_lossy().into_owned(),
                    sha256: digest,
                    owner_user_id: None,
                },
                Some("art_chain_90484f41".to_owned()),
                Some("usr_test"),
            )
            .unwrap();
        let roots =
            RingRoots::from_config(&BTreeMap::new(), &ws, std::slice::from_ref(&data)).unwrap();
        let host = LocalFileHost::new(roots.clone(), data.join("quarantine"));
        let store = RingStore::open(data.join("ring").join("ring.sqlite")).unwrap();
        let mut sctx = SchemaCtx::new();
        let pins = PlanPins::default();
        let mut tctx = ToolRunCtx {
            host: &host,
            roots: &roots,
            store: &store,
            pins: &pins,
            schema_ctx: &mut sctx,
            run_id: "r1",
            step_id: "s1",
            user_id: "usr_test",
            has_content_taint: false,
            bot_id: None,
            thread_id: None,
        };
        let run_artifacts = vec![art.id.clone()];
        let mail_cfg = MailPolicyConfig::default();
        let facts = BTreeMap::new();
        let mctx = MailToolCtx {
            mail_config: &mail_cfg,
            mail_transport: None,
            mail_reader: None,
            artifacts: Some(&registry),
            run_artifacts: &run_artifacts,
            user_attachments: &[],
            evidence: "",
            facts: &facts,
        };
        let extractor = PlainTextExtractor;
        let dctx = DocToolCtx {
            extractor: Some(&extractor),
            tool_deps: None,
            allow_vision: false,
            caller: None,
        };

        // Singular artifact:/ and plural artifacts:/ and prose artifacts/... all resolve.
        for input in [
            "artifact:/art_chain_90484f41",
            "artifacts:/chain_check_docx_90484f41.txt",
            "Read the document artifacts/chain_check_docx_90484f41.txt and verify it",
        ] {
            let res = preview_read_document(
                json!({ "file": input }),
                &mut tctx,
                Some(&mctx),
                Some(&dctx),
            )
            .await
            .unwrap_or_else(|e| panic!("expected resolve for '{input}', got {e:?}"));
            match res {
                PreviewOutcome::Result { value, .. } => {
                    assert!(value["text"].as_str().unwrap_or("").contains("Chain verified"));
                }
                _ => panic!("expected PreviewOutcome::Result"),
            }
        }

        // Unknown artifact fails with invalid_input, NEVER root 'artifact'/'artifacts' is not available.
        let err = preview_read_document(
            json!({ "file": "artifacts:/missing_other.docx" }),
            &mut tctx,
            Some(&mctx),
            Some(&dctx),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_input");
        assert!(!err.message.contains("is not available"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn list_dir_file_path_returns_parent_note_while_write_folder_validator_refuses() {
        let dir = std::env::temp_dir().join(format!(
            "maos_tools_listdir_note_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        let sub = ws.join("notes");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("readme.txt"), b"hello").unwrap();

        let mut map = BTreeMap::new();
        map.insert("documents".to_owned(), ws.to_string_lossy().into_owned());
        let roots = RingRoots::from_config(&map, &ws, &[]).unwrap();

        // Write/move destination folder validator MUST still reject a file path.
        let err = validate_folder_vpath(&roots, "dest", "documents:/notes/readme.txt").unwrap_err();
        assert!(err.message.contains("must be a folder, never a file"));

        // Read-only list_dir strips trailing file to parent folder with clear note.
        let host = LocalFileHost::new(roots.clone(), dir.join("quarantine"));
        let store = RingStore::open(dir.join("ring").join("ring.sqlite")).unwrap();
        let mut sctx = SchemaCtx::new();
        let pins = PlanPins::default();
        let mut tctx = ToolRunCtx {
            host: &host,
            roots: &roots,
            store: &store,
            pins: &pins,
            schema_ctx: &mut sctx,
            run_id: "r1",
            step_id: "s1",
            user_id: "usr_test",
            has_content_taint: false,
            bot_id: None,
            thread_id: None,
        };
        let out = preview_list_dir(
            json!({ "path": "documents:/notes/readme.txt" }),
            &mut tctx,
        )
        .await
        .unwrap();
        match out {
            PreviewOutcome::Result { value, .. } => {
                let note = value["note"].as_str().unwrap_or("");
                assert!(note.contains("listed parent folder 'documents:/notes'"));
                assert_eq!(value["resolved_parent"], "documents:/notes");
            }
            _ => panic!("expected PreviewOutcome::Result"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn read_document_reads_allowlisted_rust_file_wrapped_and_tainted() {
        let dir = std::env::temp_dir().join(format!(
            "maos_tools_code_read_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("main.rs"), b"fn main() { println!(\"hi\"); }\n").unwrap();

        let mut map = BTreeMap::new();
        map.insert("documents".to_owned(), ws.to_string_lossy().into_owned());
        let roots = RingRoots::from_config(&map, &ws, &[]).unwrap();
        let host = LocalFileHost::new(roots.clone(), dir.join("quarantine"));
        let store = RingStore::open(dir.join("ring").join("ring.sqlite")).unwrap();
        let mut sctx = SchemaCtx::new();
        let pins = PlanPins::default();
        let mut tctx = ToolRunCtx {
            host: &host,
            roots: &roots,
            store: &store,
            pins: &pins,
            schema_ctx: &mut sctx,
            run_id: "r1",
            step_id: "s1",
            user_id: "usr_test",
            has_content_taint: false,
            bot_id: None,
            thread_id: None,
        };
        let extractor = PlainTextExtractor;
        let dctx = DocToolCtx {
            extractor: Some(&extractor),
            tool_deps: None,
            allow_vision: false,
            caller: None,
        };
        let out = preview_read_document(
            json!({ "file": "documents:/main.rs" }),
            &mut tctx,
            None,
            Some(&dctx),
        )
        .await
        .unwrap();
        match out {
            PreviewOutcome::Result { value, taint_added } => {
                let text = value["text"].as_str().unwrap_or("");
                assert!(text.contains("fn main()"));
                assert!(crate::ring::mail::is_wrapped_evidence(text), "expected wrap_evidence framing: {text}");
                assert!(taint_added.iter().any(|t| t.level == TaintLevel::Content && t.source == TaintSource::File));
            }
            _ => panic!("expected PreviewOutcome::Result"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod calc_table_tests {
    use super::*;

    fn run(args: Value) -> RingResult<Value> {
        let cell = |s: &str| {
            s.parse()
                .map(TableCellValue::Number)
                .unwrap_or_else(|_| TableCellValue::Text(s.to_owned()))
        };
        let rows = [
            "Jul,North,12000,8000",
            "Jul,South,9000,7000",
            "Sep,North,16500,9900",
            "Sep,South,7900,n/a",
        ];
        let table = crate::ring::types::DocTable {
            name: "t".to_owned(),
            header: ["month", "region", "revenue", "cost"]
                .map(str::to_owned)
                .to_vec(),
            rows: rows
                .iter()
                .map(|r| r.split(',').map(cell).collect())
                .collect(),
            page: None,
        };
        calc_table(&table, &serde_json::from_value(args).unwrap())
    }

    #[test]
    fn groups_filters_and_reports_bad_columns() {
        let v = run(json!({"file":"f","value":"revenue - cost","group_by":"Region"})).unwrap();
        assert_eq!(v["results"][0], json!({"name":"North","value":10600.0}));
        assert_eq!(v["difference_highest_lowest"], json!(8600.0));
        assert_eq!(v["rows_without_numbers"], json!(1));
        let v = run(
            json!({"file":"f","value":"revenue","where_column":"month","where_equals":"September"}),
        )
        .unwrap();
        assert_eq!(v["overall"], json!(24400.0));
        let err = run(json!({"file":"f","value":"profit"})).unwrap_err();
        assert!(err.message.contains("revenue, cost"), "{}", err.message);
    }
}
