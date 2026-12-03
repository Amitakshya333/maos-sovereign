use crate::ring::filehost::FileHost;
use crate::ring::fsops::{
    apply_batch, plan_batch, undo_journal, validate_entry_name, Batch, BatchApplyMeta, BatchOpKind,
    BatchRequest,
};
use crate::ring::policy::check_pins;
use crate::ring::roots::RingRoots;
use crate::ring::store::RingStore;
use crate::ring::types::{
    ConflictPolicy, Effect, FileMeta, FileRecord, FileRef, PlanPins, RingError, RingResult,
    SearchQuery, SearchSort, Taint, TaintLevel, TaintSource, UndoPreview, VPath,
};
use crate::tools::MAX_TOOL_OUTPUT_BYTES;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

const MAX_ENUM_HANDLES: usize = 120;
const MAX_MOVED_IN_RESULT: usize = 20;

pub struct RingToolSpec {
    pub name: &'static str,
    pub effect: Effect,
    pub schema: fn(&SchemaCtx) -> Value,
}

#[derive(Debug, Clone, Default)]
pub struct SchemaCtx {
    pub handles: BTreeMap<String, FileRecord>,
    pub next_handle: usize,
    pub from_model_fill: bool,
}

impl SchemaCtx {
    pub fn new() -> Self {
        Self {
            handles: BTreeMap::new(),
            next_handle: 1,
            from_model_fill: false,
        }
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

pub fn find_tool(name: &str) -> Option<&'static RingToolSpec> {
    RING_FS_TOOLS.iter().find(|t| t.name == name)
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
    match name {
        "list_dir" => preview_list_dir(args, ctx).await,
        "search_files" => preview_search_files(args, ctx).await,
        "move_files" => preview_move_or_copy(args, ctx, BatchOpKind::Move).await,
        "copy_files" => preview_move_or_copy(args, ctx, BatchOpKind::Copy).await,
        "rename_files" => preview_rename_files(args, ctx).await,
        "make_dir" => preview_make_dir(args, ctx).await,
        "trash_files" => preview_trash_files(args, ctx).await,
        "undo_last" => preview_undo_last(args, ctx).await,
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
