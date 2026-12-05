use crate::artifacts::ArtifactRegistry;
use crate::ring::filehost::{sha256_file, FileHost};
use crate::ring::roots::RingRoots;
use crate::ring::store::RingStore;
use crate::ring::types::{
    now_utc_rfc3339, AppliedOp, ConflictPolicy, FileOp, FileOpPreviewItem, FileOpsCounts,
    FileOpsPreview, JournalId, JournalKind, JournalOpRow, JournalRow, JournalStatus, OpKind,
    OpOutcome, OpStatus, PreviewConflict, RingError, RingResult, VPath, RESERVED_WINDOWS_NAMES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_CONFLICT_SUFFIX: usize = 99;
const MAX_PREVIEW_OPS: usize = 200;
const MAX_NAME_BYTES: usize = 200;
const MAX_RENAME_CHARS: usize = 120;
pub const MAX_ARCHIVE_INPUT_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchOpKind {
    Move,
    Copy,
    Rename,
    Mkdir,
    Trash,
    Archive,
}

#[derive(Debug, Clone)]
pub enum BatchRequest {
    Move { from: VPath, dest_dir: VPath },
    Copy { from: VPath, dest_dir: VPath },
    Rename { from: VPath, new_name: String },
    Mkdir { dir: VPath },
    Trash { from: VPath },
    Archive { to: VPath, sources: Vec<VPath> },
}

#[derive(Debug, Clone)]
pub struct PlannedOp {
    pub op: FileOp,
    pub expected_size: Option<u64>,
    pub expected_mtime_ns: Option<i128>,
    pub expected_modified: Option<String>,
    pub conflict: Option<PreviewConflict>,
    pub pre_skipped: bool,
}

#[derive(Debug, Clone)]
pub struct Batch {
    pub journal_id: String,
    pub kind: BatchOpKind,
    pub ops: Vec<PlannedOp>,
    pub preview: FileOpsPreview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpFailure {
    pub idx: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedEntry {
    pub from: VPath,
    pub to: VPath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchApplyResult {
    pub journal_id: String,
    pub status: JournalStatus,
    pub applied: usize,
    pub skipped: usize,
    pub dirs_created: usize,
    pub failed: Vec<OpFailure>,
    pub moved: Vec<MovedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoResult {
    pub journal_id: String,
    pub status: JournalStatus,
    pub undone: usize,
    pub failed: Vec<OpFailure>,
}

/// Validate and sanitize a single file or folder name according to PLATFORMS P9 and CONTRACTS C6.3.
pub fn validate_entry_name(raw: &str, allow_empty: bool) -> RingResult<String> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(RingError::invalid_input("name contains control characters"));
    }
    const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    if raw.chars().any(|c| FORBIDDEN.contains(&c)) {
        return Err(RingError::invalid_input(format!(
            "name '{raw}' contains forbidden characters"
        )));
    }
    let trimmed = raw.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        if allow_empty && raw.is_empty() {
            return Ok(String::new());
        }
        return Err(RingError::invalid_input("name must not be empty"));
    }
    if trimmed.len() > MAX_NAME_BYTES {
        return Err(RingError::invalid_input(format!(
            "name exceeds {MAX_NAME_BYTES} bytes"
        )));
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    if RESERVED_WINDOWS_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem))
    {
        return Err(RingError::invalid_input(format!(
            "reserved device name '{trimmed}' is not allowed"
        )));
    }
    Ok(trimmed.to_owned())
}

pub async fn plan_batch(
    host: &dyn FileHost,
    kind: BatchOpKind,
    requests: Vec<BatchRequest>,
    on_conflict: ConflictPolicy,
) -> RingResult<Batch> {
    plan_batch_with_artifacts(host, None, kind, requests, on_conflict).await
}

pub async fn plan_batch_with_artifacts(
    host: &dyn FileHost,
    artifacts: Option<&ArtifactRegistry>,
    kind: BatchOpKind,
    requests: Vec<BatchRequest>,
    on_conflict: ConflictPolicy,
) -> RingResult<Batch> {
    let journal_id = JournalId::new().0;
    let mut ops: Vec<PlannedOp> = Vec::new();
    let mut planned_dirs: HashSet<String> = HashSet::new();
    let mut planned_dests: HashSet<String> = HashSet::new();
    let mut counts = FileOpsCounts::default();

    for req in requests {
        match req {
            BatchRequest::Mkdir { dir } => {
                ensure_mkdir_ops(host, &dir, &mut planned_dirs, &mut ops, &mut counts).await?;
            }
            BatchRequest::Move { from, dest_dir } | BatchRequest::Copy { from, dest_dir } => {
                let is_move = matches!(kind, BatchOpKind::Move);
                let (file_name, src_size, src_mtime_ns, src_modified) = if !is_move
                    && from.root() == "artifact"
                {
                    let reg = artifacts.ok_or_else(|| {
                        RingError::new("unavailable", "artifact registry is unavailable")
                    })?;
                    let art_id = from.rel();
                    let loaded =
                        reg.get_bytes(art_id)
                            .map_err(RingError::from)?
                            .ok_or_else(|| {
                                RingError::not_found(
                                    "not_found",
                                    format!("artifact '{art_id}' not found"),
                                )
                            })?;
                    let art = loaded.metadata;
                    let fname = Path::new(&art.path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|n| !n.trim().is_empty())
                        .ok_or_else(|| {
                            RingError::invalid_input(format!(
                                "artifact '{art_id}' missing valid filename"
                            ))
                        })?
                        .to_owned();
                    (fname, loaded.bytes.len() as u64, None, None)
                } else {
                    let src_meta = host.stat(&from).await?.ok_or_else(|| {
                        RingError::invalid_input(format!("source file '{from}' does not exist"))
                    })?;
                    if src_meta.is_dir {
                        return Err(RingError::invalid_input(format!(
                            "source '{from}' is a directory; expected a file"
                        )));
                    }
                    let fname = from
                        .file_name()
                        .ok_or_else(|| {
                            RingError::invalid_input(format!("source '{from}' missing file name"))
                        })?
                        .to_owned();
                    (
                        fname,
                        src_meta.size,
                        src_meta.modified_ns,
                        Some(src_meta.modified),
                    )
                };
                ensure_mkdir_ops(host, &dest_dir, &mut planned_dirs, &mut ops, &mut counts).await?;

                let (resolved_to, conflict, pre_skipped) = resolve_dest_conflict(
                    host,
                    &dest_dir,
                    &file_name,
                    on_conflict,
                    &mut planned_dests,
                )
                .await?;

                match conflict {
                    Some(PreviewConflict::Renamed) => counts.conflicts += 1,
                    Some(PreviewConflict::Skipped) => {
                        counts.conflicts += 1;
                        counts.skipped += 1;
                    }
                    None => {}
                }

                let op = if is_move {
                    if !pre_skipped {
                        counts.r#move += 1;
                    }
                    FileOp::Move {
                        idx: 0,
                        from,
                        to: resolved_to,
                        sha256: None,
                    }
                } else {
                    if !pre_skipped {
                        counts.copy += 1;
                    }
                    FileOp::Copy {
                        idx: 0,
                        from,
                        to: resolved_to,
                        sha256: None,
                    }
                };
                ops.push(PlannedOp {
                    op,
                    expected_size: Some(src_size),
                    expected_mtime_ns: src_mtime_ns,
                    expected_modified: src_modified,
                    conflict,
                    pre_skipped,
                });
            }
            BatchRequest::Rename { from, new_name } => {
                let clean_name = validate_entry_name(&new_name, false)?;
                if clean_name.chars().count() > MAX_RENAME_CHARS {
                    return Err(RingError::invalid_input(format!(
                        "new_name exceeds {MAX_RENAME_CHARS} characters"
                    )));
                }
                let src_meta = host.stat(&from).await?.ok_or_else(|| {
                    RingError::invalid_input(format!("source file '{from}' does not exist"))
                })?;
                if src_meta.is_dir {
                    return Err(RingError::invalid_input(format!(
                        "source '{from}' is a directory; expected a file"
                    )));
                }
                let old_name = from.file_name().ok_or_else(|| {
                    RingError::invalid_input(format!("source '{from}' missing file name"))
                })?;
                let old_ext = Path::new(old_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let new_ext = Path::new(&clean_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if old_ext != new_ext {
                    return Err(RingError::invalid_input(format!(
                        "rename cannot change file extension from '.{old_ext}' to '.{new_ext}'"
                    )));
                }

                let parent = from.parent().ok_or_else(|| {
                    RingError::invalid_input(format!("source '{from}' has no parent directory"))
                })?;
                let (resolved_to, conflict, pre_skipped) = resolve_dest_conflict(
                    host,
                    &parent,
                    &clean_name,
                    on_conflict,
                    &mut planned_dests,
                )
                .await?;

                match conflict {
                    Some(PreviewConflict::Renamed) => counts.conflicts += 1,
                    Some(PreviewConflict::Skipped) => {
                        counts.conflicts += 1;
                        counts.skipped += 1;
                    }
                    None => {}
                }
                if !pre_skipped {
                    counts.rename += 1;
                }

                ops.push(PlannedOp {
                    op: FileOp::Rename {
                        idx: 0,
                        from,
                        to: resolved_to,
                        sha256: None,
                    },
                    expected_size: Some(src_meta.size),
                    expected_mtime_ns: src_meta.modified_ns,
                    expected_modified: Some(src_meta.modified),
                    conflict,
                    pre_skipped,
                });
            }
            BatchRequest::Trash { from } => {
                let src_meta = host.stat(&from).await?.ok_or_else(|| {
                    RingError::invalid_input(format!("source file '{from}' does not exist"))
                })?;
                if src_meta.is_dir {
                    return Err(RingError::invalid_input(format!(
                        "cannot trash directory '{from}': Ring trashes files only"
                    )));
                }
                counts.trash += 1;
                ops.push(PlannedOp {
                    op: FileOp::Trash {
                        idx: 0,
                        journal_id: journal_id.clone(),
                        from,
                        sha256: None,
                    },
                    expected_size: Some(src_meta.size),
                    expected_mtime_ns: src_meta.modified_ns,
                    expected_modified: Some(src_meta.modified),
                    conflict: None,
                    pre_skipped: false,
                });
            }
            BatchRequest::Archive { to, sources } => {
                if sources.is_empty() {
                    return Err(RingError::invalid_input(
                        "archive requires at least one source file",
                    ));
                }
                let mut total_bytes: u64 = 0;
                for src in &sources {
                    let meta = host.stat(src).await?.ok_or_else(|| {
                        RingError::invalid_input(format!("source file '{src}' does not exist"))
                    })?;
                    if meta.is_dir {
                        return Err(RingError::invalid_input(format!(
                            "cannot archive directory '{src}': Ring archives files only"
                        )));
                    }
                    total_bytes = total_bytes.saturating_add(meta.size);
                    if total_bytes > MAX_ARCHIVE_INPUT_BYTES {
                        return Err(RingError::invalid_input(
                            "archive input size exceeds 500 MB limit",
                        ));
                    }
                }
                let dest_dir = to.parent().ok_or_else(|| {
                    RingError::invalid_input(format!("archive '{to}' missing parent directory"))
                })?;
                let raw_name = to.file_name().ok_or_else(|| {
                    RingError::invalid_input(format!("archive '{to}' missing file name"))
                })?;
                let clean_name = validate_entry_name(raw_name, false)?;
                if !clean_name.to_ascii_lowercase().ends_with(".zip") {
                    return Err(RingError::invalid_input(
                        "archive filename must end with .zip",
                    ));
                }
                ensure_mkdir_ops(host, &dest_dir, &mut planned_dirs, &mut ops, &mut counts).await?;
                let (resolved_to, conflict, pre_skipped) = resolve_dest_conflict(
                    host,
                    &dest_dir,
                    &clean_name,
                    ConflictPolicy::Rename,
                    &mut planned_dests,
                )
                .await?;
                if matches!(conflict, Some(PreviewConflict::Renamed)) {
                    counts.conflicts += 1;
                }
                if !pre_skipped {
                    counts.archive += 1;
                }
                ops.push(PlannedOp {
                    op: FileOp::Archive {
                        idx: 0,
                        to: resolved_to,
                        sources,
                    },
                    expected_size: Some(total_bytes),
                    expected_mtime_ns: None,
                    expected_modified: None,
                    conflict,
                    pre_skipped,
                });
            }
        }
    }

    for (idx, item) in ops.iter_mut().enumerate() {
        set_op_idx(&mut item.op, idx);
    }

    let truncated = ops.len() > MAX_PREVIEW_OPS;
    let preview_ops: Vec<FileOpPreviewItem> = ops
        .iter()
        .take(MAX_PREVIEW_OPS)
        .map(|item| FileOpPreviewItem {
            idx: item.op.idx(),
            op: item.op.kind(),
            from: item.op.from_vpath().cloned(),
            to: item.op.to_vpath().cloned(),
            size: item.expected_size,
            conflict: item.conflict.clone(),
        })
        .collect();

    let preview = FileOpsPreview {
        kind: "file_ops".to_owned(),
        journal_id: journal_id.clone(),
        counts,
        ops: preview_ops,
        truncated,
    };

    Ok(Batch {
        journal_id,
        kind,
        ops,
        preview,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct BatchApplyMeta<'a> {
    pub run_id: &'a str,
    pub step_id: &'a str,
    pub user_id: &'a str,
    pub label: &'a str,
}

pub async fn apply_batch(
    host: &dyn FileHost,
    store: &RingStore,
    batch: &Batch,
    exclude_ops: &[usize],
    meta: BatchApplyMeta<'_>,
) -> RingResult<BatchApplyResult> {
    apply_batch_with_artifacts(host, None, None, store, batch, exclude_ops, meta).await
}

pub async fn apply_batch_with_artifacts(
    host: &dyn FileHost,
    roots: Option<&RingRoots>,
    artifacts: Option<&ArtifactRegistry>,
    store: &RingStore,
    batch: &Batch,
    exclude_ops: &[usize],
    meta: BatchApplyMeta<'_>,
) -> RingResult<BatchApplyResult> {
    let journal = JournalRow {
        journal_id: batch.journal_id.clone(),
        run_id: meta.run_id.to_owned(),
        step_id: meta.step_id.to_owned(),
        user_id: meta.user_id.to_owned(),
        kind: JournalKind::FileOps,
        label: meta.label.to_owned(),
        status: JournalStatus::Pending,
        created_at: now_utc_rfc3339(),
        undone_at: None,
    };

    let op_rows: Vec<JournalOpRow> = batch
        .ops
        .iter()
        .map(|item| JournalOpRow {
            journal_id: batch.journal_id.clone(),
            idx: item.op.idx(),
            op: item.op.kind(),
            src: None,
            dst: None,
            src_vpath: item.op.from_vpath().cloned(),
            dst_vpath: item.op.to_vpath().cloned(),
            size_bytes: item.expected_size,
            sha256: None,
            status: OpStatus::Pending,
            error: None,
        })
        .collect();

    store.insert_pending_journal(&journal, &op_rows)?;

    let exclude_set: HashSet<usize> = exclude_ops.iter().copied().collect();
    let has_archive = batch
        .ops
        .iter()
        .any(|item| matches!(item.op, FileOp::Archive { .. }));
    let mut archive_ok = !has_archive;
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let mut dirs_created = 0usize;
    let mut failed: Vec<OpFailure> = Vec::new();
    let mut moved: Vec<MovedEntry> = Vec::new();
    let mut abort_remaining_for_space = false;

    for item in &batch.ops {
        let idx = item.op.idx();
        if matches!(item.op, FileOp::Trash { .. }) && !archive_ok {
            let reason = "archive skipped or failed".to_owned();
            store.update_op_status(
                &batch.journal_id,
                idx,
                OpStatus::Failed,
                None,
                None,
                Some(&reason),
            )?;
            failed.push(OpFailure { idx, reason });
            continue;
        }
        if abort_remaining_for_space || exclude_set.contains(&idx) || item.pre_skipped {
            if matches!(item.op, FileOp::Archive { .. }) {
                archive_ok = false;
            }
            store.update_op_status(&batch.journal_id, idx, OpStatus::Skipped, None, None, None)?;
            skipped += 1;
            continue;
        }

        if let FileOp::Mkdir { .. } = &item.op {
            match host.apply(&item.op).await {
                Ok(OpOutcome::Applied { .. }) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Done,
                        None,
                        None,
                        None,
                    )?;
                    dirs_created += 1;
                }
                Ok(OpOutcome::Conflict { reason }) | Ok(OpOutcome::UndoConflict { reason }) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(&reason),
                    )?;
                    failed.push(OpFailure { idx, reason });
                }
                Ok(OpOutcome::Failed { reason, .. }) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(&reason),
                    )?;
                    failed.push(OpFailure { idx, reason });
                }
                Err(e) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(e.code),
                    )?;
                    failed.push(OpFailure {
                        idx,
                        reason: e.message,
                    });
                }
            }
            continue;
        }

        if let FileOp::Archive { to, .. } = &item.op {
            match host.apply(&item.op).await {
                Ok(OpOutcome::Applied { .. }) => {
                    let dst_meta = match host.stat(to).await {
                        Ok(m) => m,
                        Err(e) => {
                            store.update_op_status(
                                &batch.journal_id,
                                idx,
                                OpStatus::Failed,
                                None,
                                None,
                                Some(e.code),
                            )?;
                            failed.push(OpFailure {
                                idx,
                                reason: e.message,
                            });
                            archive_ok = false;
                            abort_remaining_for_space = true;
                            continue;
                        }
                    };
                    let dst_sha = match host.hash(to).await {
                        Ok(h) => h,
                        Err(e) => {
                            store.update_op_status(
                                &batch.journal_id,
                                idx,
                                OpStatus::Failed,
                                None,
                                None,
                                Some(e.code),
                            )?;
                            failed.push(OpFailure {
                                idx,
                                reason: e.message,
                            });
                            archive_ok = false;
                            abort_remaining_for_space = true;
                            continue;
                        }
                    };
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Done,
                        dst_meta.as_ref().map(|m| m.size),
                        Some(&dst_sha),
                        None,
                    )?;
                    applied += 1;
                    archive_ok = true;
                    moved.push(MovedEntry {
                        from: to.clone(),
                        to: to.clone(),
                    });
                }
                Ok(OpOutcome::Conflict { reason })
                | Ok(OpOutcome::UndoConflict { reason })
                | Ok(OpOutcome::Failed { reason, .. }) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(&reason),
                    )?;
                    failed.push(OpFailure { idx, reason });
                    archive_ok = false;
                    abort_remaining_for_space = true;
                }
                Err(e) => {
                    store.update_op_status(
                        &batch.journal_id,
                        idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(e.code),
                    )?;
                    failed.push(OpFailure {
                        idx,
                        reason: e.message,
                    });
                    archive_ok = false;
                    abort_remaining_for_space = true;
                }
            }
            continue;
        }

        let Some(from_vp) = item.op.from_vpath() else {
            continue;
        };
        if let (FileOp::Copy { from, to, .. }, Some(roots_ref), Some(art_reg)) =
            (&item.op, roots, artifacts)
        {
            if from.root() == "artifact" {
                match copy_artifact_to_root(art_reg, roots_ref, from.rel(), to) {
                    Ok((sz, sha)) => {
                        store.update_op_status(
                            &batch.journal_id,
                            idx,
                            OpStatus::Done,
                            Some(sz),
                            Some(&sha),
                            None,
                        )?;
                        applied += 1;
                        moved.push(MovedEntry {
                            from: from.clone(),
                            to: to.clone(),
                        });
                    }
                    Err(e) => {
                        store.update_op_status(
                            &batch.journal_id,
                            idx,
                            OpStatus::Failed,
                            None,
                            None,
                            Some(&e.message),
                        )?;
                        failed.push(OpFailure {
                            idx,
                            reason: e.message,
                        });
                    }
                }
                continue;
            }
        }
        let current_meta = match host.stat(from_vp).await {
            Ok(m) => m,
            Err(e) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Failed,
                    None,
                    None,
                    Some(e.code),
                )?;
                failed.push(OpFailure {
                    idx,
                    reason: e.message,
                });
                continue;
            }
        };
        let changed = match current_meta {
            None => true,
            Some(meta) => {
                Some(meta.size) != item.expected_size
                    || (item.expected_mtime_ns.is_some()
                        && meta.modified_ns != item.expected_mtime_ns)
                    || (item.expected_mtime_ns.is_none()
                        && Some(&meta.modified) != item.expected_modified.as_ref())
            }
        };

        if changed {
            store.update_op_status(
                &batch.journal_id,
                idx,
                OpStatus::Failed,
                None,
                None,
                Some("conflict_changed"),
            )?;
            failed.push(OpFailure {
                idx,
                reason: "conflict_changed".to_owned(),
            });
            continue;
        }

        let sha256 = match host.hash(from_vp).await {
            Ok(h) => h,
            Err(e) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Failed,
                    None,
                    None,
                    Some(e.code),
                )?;
                failed.push(OpFailure {
                    idx,
                    reason: e.message,
                });
                continue;
            }
        };
        // Persist computed size + SHA-256 onto Pending row before host.apply (C5-16 crash recovery).
        store.update_op_status(
            &batch.journal_id,
            idx,
            OpStatus::Pending,
            item.expected_size,
            Some(&sha256),
            None,
        )?;
        let op_with_hash = with_sha256(&item.op, sha256.clone());

        match host.apply(&op_with_hash).await {
            Ok(OpOutcome::Applied { .. }) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Done,
                    item.expected_size,
                    Some(&sha256),
                    None,
                )?;
                applied += 1;
                if let (Some(from), Some(to)) = (item.op.from_vpath(), item.op.to_vpath()) {
                    if matches!(item.op.kind(), OpKind::Move | OpKind::Rename | OpKind::Copy) {
                        moved.push(MovedEntry {
                            from: from.clone(),
                            to: to.clone(),
                        });
                    }
                }
            }
            Ok(OpOutcome::Conflict { reason } | OpOutcome::UndoConflict { reason }) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Failed,
                    item.expected_size,
                    Some(&sha256),
                    Some(&reason),
                )?;
                failed.push(OpFailure { idx, reason });
            }
            Ok(OpOutcome::Failed { reason, .. }) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Failed,
                    item.expected_size,
                    Some(&sha256),
                    Some(&reason),
                )?;
                if reason == "not enough free space" {
                    abort_remaining_for_space = true;
                }
                failed.push(OpFailure { idx, reason });
            }
            Err(e) => {
                store.update_op_status(
                    &batch.journal_id,
                    idx,
                    OpStatus::Failed,
                    item.expected_size,
                    Some(&sha256),
                    Some(e.code),
                )?;
                failed.push(OpFailure {
                    idx,
                    reason: e.message,
                });
            }
        }
    }

    let final_status = if failed.is_empty() {
        JournalStatus::Applied
    } else {
        JournalStatus::Partial
    };
    store.finalize_journal_status(&batch.journal_id, final_status, None)?;

    Ok(BatchApplyResult {
        journal_id: batch.journal_id.clone(),
        status: final_status,
        applied,
        skipped,
        dirs_created,
        failed,
        moved,
    })
}

pub async fn undo_journal(
    host: &dyn FileHost,
    store: &RingStore,
    journal_id: &str,
    user_id: &str,
) -> RingResult<UndoResult> {
    let Some((journal, ops)) = store.load_journal(journal_id)? else {
        return Err(RingError::not_found(
            "journal_not_found",
            format!("journal '{journal_id}' not found"),
        ));
    };
    if journal.user_id != user_id {
        return Err(RingError::not_found(
            "journal_not_found",
            format!("journal '{journal_id}' not found"),
        ));
    }
    if !matches!(
        journal.status,
        JournalStatus::Applied | JournalStatus::Partial
    ) {
        return Err(RingError::new(
            "not_undoable",
            format!(
                "journal '{journal_id}' has status '{:?}' and cannot be undone",
                journal.status
            ),
        ));
    }

    let mut undone = 0usize;
    let mut failed = Vec::new();

    for op in ops.iter().rev() {
        if op.status != OpStatus::Done {
            continue;
        }
        let applied_op = AppliedOp {
            journal_id: journal.journal_id.clone(),
            idx: op.idx,
            op: op.op,
            from: op.src_vpath.clone(),
            to: op.dst_vpath.clone(),
            size_bytes: op.size_bytes,
            sha256: op.sha256.clone(),
        };

        match host.undo(&applied_op).await {
            Ok(OpOutcome::Applied { .. }) => {
                store.update_op_status(
                    &journal.journal_id,
                    op.idx,
                    OpStatus::Undone,
                    None,
                    None,
                    None,
                )?;
                undone += 1;
            }
            Ok(OpOutcome::UndoConflict { reason })
            | Ok(OpOutcome::Conflict { reason })
            | Ok(OpOutcome::Failed { reason, .. }) => {
                store.update_op_status(
                    &journal.journal_id,
                    op.idx,
                    OpStatus::UndoFailed,
                    None,
                    None,
                    Some(&reason),
                )?;
                failed.push(OpFailure {
                    idx: op.idx,
                    reason,
                });
            }
            Err(e) => {
                let reason = e.message;
                store.update_op_status(
                    &journal.journal_id,
                    op.idx,
                    OpStatus::UndoFailed,
                    None,
                    None,
                    Some(&reason),
                )?;
                failed.push(OpFailure {
                    idx: op.idx,
                    reason,
                });
            }
        }
    }

    let final_status = if failed.is_empty() {
        JournalStatus::Undone
    } else {
        JournalStatus::UndoPartial
    };
    let ts = now_utc_rfc3339();
    store.finalize_journal_status(&journal.journal_id, final_status, Some(&ts))?;

    Ok(UndoResult {
        journal_id: journal.journal_id,
        status: final_status,
        undone,
        failed,
    })
}

/// Reconcile any journals left `pending` after a daemon crash (ARCHITECTURE A6).
pub async fn reconcile_after_crash(
    host: &dyn FileHost,
    store: &RingStore,
    quarantine_dir: &Path,
) -> RingResult<usize> {
    let pending = store.list_pending_journals()?;
    let mut reconciled_count = 0usize;

    for (journal, ops) in pending {
        let mut any_failed = false;

        for op in &ops {
            if op.status != OpStatus::Pending {
                if op.status == OpStatus::Failed {
                    any_failed = true;
                }
                continue;
            }

            match reconcile_one_pending_op(host, store, quarantine_dir, &journal.journal_id, op)
                .await
            {
                Ok(op_failed) => {
                    if op_failed {
                        any_failed = true;
                    }
                }
                Err(err) => {
                    any_failed = true;
                    store.update_op_status(
                        &journal.journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(err.code),
                    )?;
                }
            }
        }

        let status = if any_failed {
            JournalStatus::Partial
        } else {
            JournalStatus::Applied
        };
        store.finalize_journal_status(&journal.journal_id, status, None)?;
        reconciled_count += 1;
    }

    Ok(reconciled_count)
}

async fn reconcile_one_pending_op(
    host: &dyn FileHost,
    store: &RingStore,
    quarantine_dir: &Path,
    journal_id: &str,
    op: &JournalOpRow,
) -> RingResult<bool> {
    let mut failed = false;
    match op.op {
        OpKind::Mkdir => {
            let exists_dir = match op.dst_vpath.as_ref() {
                Some(vp) => host.stat(vp).await?.map(|m| m.is_dir).unwrap_or(false),
                None => false,
            };
            if exists_dir {
                store.update_op_status(journal_id, op.idx, OpStatus::Done, None, None, None)?;
            } else {
                failed = true;
                store.update_op_status(
                    journal_id,
                    op.idx,
                    OpStatus::Failed,
                    None,
                    None,
                    Some("interrupted"),
                )?;
            }
        }
        OpKind::Move | OpKind::Rename | OpKind::Copy => {
            let (Some(src_vp), Some(dst_vp)) = (op.src_vpath.as_ref(), op.dst_vpath.as_ref())
            else {
                store.update_op_status(
                    journal_id,
                    op.idx,
                    OpStatus::Failed,
                    None,
                    None,
                    Some("missing"),
                )?;
                return Ok(true);
            };
            // `artifact:/` is an in-memory registry rather than a FileHost root (C3-06).
            if op.op == OpKind::Copy && src_vp.root() == "artifact" {
                match host.stat(dst_vp).await? {
                    Some(dm) => {
                        let dst_hash = host.hash(dst_vp).await?;
                        let size_ok = op.size_bytes.map(|s| s == dm.size).unwrap_or(true);
                        let hash_ok = op.sha256.as_deref() == Some(dst_hash.as_str());
                        if size_ok && hash_ok {
                            store.update_op_status(
                                journal_id,
                                op.idx,
                                OpStatus::Done,
                                Some(dm.size),
                                Some(&dst_hash),
                                None,
                            )?;
                        } else {
                            failed = true;
                            store.update_op_status(
                                journal_id,
                                op.idx,
                                OpStatus::Failed,
                                None,
                                None,
                                Some("checksum_mismatch"),
                            )?;
                        }
                    }
                    None => {
                        failed = true;
                        store.update_op_status(
                            journal_id,
                            op.idx,
                            OpStatus::Failed,
                            None,
                            None,
                            Some("interrupted"),
                        )?;
                    }
                }
                return Ok(failed);
            }

            let src_meta = host.stat(src_vp).await?;
            let dst_meta = host.stat(dst_vp).await?;

            match (src_meta, dst_meta) {
                (Some(_), None) => {
                    failed = true;
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some("interrupted"),
                    )?;
                }
                (None, Some(dm)) => {
                    let dst_hash = host.hash(dst_vp).await?;
                    let size_ok = op.size_bytes.map(|s| s == dm.size).unwrap_or(true);
                    let hash_ok = op.sha256.as_deref() == Some(dst_hash.as_str());
                    if size_ok && hash_ok {
                        store.update_op_status(
                            journal_id,
                            op.idx,
                            OpStatus::Done,
                            Some(dm.size),
                            Some(&dst_hash),
                            None,
                        )?;
                    } else {
                        failed = true;
                        store.update_op_status(
                            journal_id,
                            op.idx,
                            OpStatus::Failed,
                            None,
                            None,
                            Some("checksum_mismatch"),
                        )?;
                    }
                }
                (Some(_), Some(_)) => {
                    failed = true;
                    let dst_hash = host.hash(dst_vp).await?;
                    let matches_journal = op.sha256.as_deref() == Some(dst_hash.as_str());

                    // Remove partial destination so source remains canonical (A6).
                    if let Some(abs_dst) = op.dst.as_deref() {
                        let p = PathBuf::from(abs_dst);
                        let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(p)).await;
                    } else {
                        let _ = host
                            .apply(&FileOp::Trash {
                                idx: op.idx,
                                journal_id: format!("{journal_id}_reconcile"),
                                from: dst_vp.clone(),
                                sha256: Some(dst_hash),
                            })
                            .await;
                    }

                    let err_code = if matches_journal {
                        "interrupted_after_copy"
                    } else {
                        "interrupted"
                    };
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(err_code),
                    )?;
                }
                (None, None) => {
                    failed = true;
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some("missing"),
                    )?;
                }
            }
        }
        OpKind::Trash => {
            let Some(src_vp) = op.src_vpath.as_ref() else {
                store.update_op_status(
                    journal_id,
                    op.idx,
                    OpStatus::Failed,
                    None,
                    None,
                    Some("missing"),
                )?;
                return Ok(true);
            };
            let src_exists = host.stat(src_vp).await?.is_some();
            let file_name = src_vp.file_name().unwrap_or("");
            let q_path = op.dst.as_deref().map(PathBuf::from).unwrap_or_else(|| {
                quarantine_dir
                    .join(journal_id)
                    .join(format!("{}__{file_name}", op.idx))
            });
            let q_check = q_path.clone();
            let dst_info =
                tokio::task::spawn_blocking(move || -> RingResult<Option<(u64, String)>> {
                    let Ok(meta) = std::fs::symlink_metadata(&q_check) else {
                        return Ok(None);
                    };
                    let h = sha256_file(&q_check)?;
                    Ok(Some((meta.len(), h)))
                })
                .await
                .map_err(|e| RingError::internal(format!("reconcile join error: {e}")))??;

            match (src_exists, dst_info) {
                (true, None) => {
                    failed = true;
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some("interrupted"),
                    )?;
                }
                (false, Some((dsize, dhash))) => {
                    let size_ok = op.size_bytes.map(|s| s == dsize).unwrap_or(true);
                    let hash_ok = op.sha256.as_deref() == Some(dhash.as_str());
                    if size_ok && hash_ok {
                        store.update_op_status(
                            journal_id,
                            op.idx,
                            OpStatus::Done,
                            Some(dsize),
                            Some(&dhash),
                            None,
                        )?;
                    } else {
                        failed = true;
                        store.update_op_status(
                            journal_id,
                            op.idx,
                            OpStatus::Failed,
                            None,
                            None,
                            Some("checksum_mismatch"),
                        )?;
                    }
                }
                (true, Some((_, dhash))) => {
                    failed = true;
                    let matches_journal = op.sha256.as_deref() == Some(dhash.as_str());
                    let q_rm = q_path.clone();
                    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(q_rm)).await;
                    let err_code = if matches_journal {
                        "interrupted_after_copy"
                    } else {
                        "interrupted"
                    };
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some(err_code),
                    )?;
                }
                (false, None) => {
                    failed = true;
                    store.update_op_status(
                        journal_id,
                        op.idx,
                        OpStatus::Failed,
                        None,
                        None,
                        Some("missing"),
                    )?;
                }
            }
        }
        OpKind::Archive | OpKind::Restore => {
            failed = true;
            store.update_op_status(
                journal_id,
                op.idx,
                OpStatus::Failed,
                None,
                None,
                Some("interrupted"),
            )?;
        }
    }
    Ok(failed)
}

pub async fn purge_expired(
    store: &RingStore,
    quarantine_dir: &Path,
    retention_days: u32,
) -> RingResult<usize> {
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(retention_days as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let candidates = store.list_expired_candidates(&cutoff)?;
    let mut purged = 0usize;

    for journal in candidates {
        let dir = quarantine_dir.join(&journal.journal_id);
        tokio::task::spawn_blocking(move || -> RingResult<()> {
            if dir.exists() {
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| RingError::io(format!("failed purging quarantine: {e}")))?;
            }
            Ok(())
        })
        .await
        .map_err(|e| RingError::internal(format!("purge join error: {e}")))??;

        store.mark_journal_expired(&journal.journal_id)?;
        purged += 1;
    }

    Ok(purged)
}

async fn ensure_mkdir_ops(
    host: &dyn FileHost,
    dir: &VPath,
    planned_dirs: &mut HashSet<String>,
    ops: &mut Vec<PlannedOp>,
    counts: &mut FileOpsCounts,
) -> RingResult<()> {
    if dir.rel().is_empty() {
        return Ok(());
    }
    let mut acc = String::new();
    for seg in dir.rel().split('/') {
        if seg.is_empty() {
            continue;
        }
        let clean_seg = validate_entry_name(seg, false)?;
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(&clean_seg);
        let prefix_vp = VPath::from_parts(dir.root(), &acc)?;
        let key = norm_key(&prefix_vp);
        if planned_dirs.contains(&key) {
            continue;
        }
        match host.stat(&prefix_vp).await? {
            Some(meta) if meta.is_dir => {
                planned_dirs.insert(key);
            }
            Some(_) => {
                return Err(RingError::invalid_input(format!(
                    "destination folder '{prefix_vp}' is an existing file"
                )));
            }
            None => {
                planned_dirs.insert(key);
                counts.mkdir += 1;
                ops.push(PlannedOp {
                    op: FileOp::Mkdir {
                        idx: 0,
                        to: prefix_vp,
                    },
                    expected_size: None,
                    expected_mtime_ns: None,
                    expected_modified: None,
                    conflict: None,
                    pre_skipped: false,
                });
            }
        }
    }
    Ok(())
}

async fn resolve_dest_conflict(
    host: &dyn FileHost,
    dest_dir: &VPath,
    file_name: &str,
    on_conflict: ConflictPolicy,
    planned_dests: &mut HashSet<String>,
) -> RingResult<(VPath, Option<PreviewConflict>, bool)> {
    let initial = dest_dir.join(file_name)?;
    if !is_taken(host, &initial, planned_dests).await? {
        planned_dests.insert(norm_key(&initial));
        return Ok((initial, None, false));
    }

    if on_conflict == ConflictPolicy::Skip {
        return Ok((initial, Some(PreviewConflict::Skipped), true));
    }

    let (stem, ext) = split_stem_ext(file_name);
    for n in 2..=MAX_CONFLICT_SUFFIX {
        let candidate_name = if ext.is_empty() {
            format!("{stem} ({n})")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let candidate = dest_dir.join(&candidate_name)?;
        if !is_taken(host, &candidate, planned_dests).await? {
            planned_dests.insert(norm_key(&candidate));
            return Ok((candidate, Some(PreviewConflict::Renamed), false));
        }
    }

    Ok((initial, Some(PreviewConflict::Skipped), true))
}

async fn is_taken(
    host: &dyn FileHost,
    candidate: &VPath,
    planned_dests: &HashSet<String>,
) -> RingResult<bool> {
    if planned_dests.contains(&norm_key(candidate)) {
        return Ok(true);
    }
    Ok(host.stat(candidate).await?.is_some())
}

fn norm_key(vp: &VPath) -> String {
    if cfg!(windows) {
        vp.as_str().to_ascii_lowercase()
    } else {
        vp.as_str().to_owned()
    }
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, e),
        _ => (name, ""),
    }
}

fn set_op_idx(op: &mut FileOp, new_idx: usize) {
    match op {
        FileOp::Mkdir { idx, .. }
        | FileOp::Move { idx, .. }
        | FileOp::Copy { idx, .. }
        | FileOp::Rename { idx, .. }
        | FileOp::Trash { idx, .. }
        | FileOp::Archive { idx, .. } => *idx = new_idx,
    }
}

fn with_sha256(op: &FileOp, hash: String) -> FileOp {
    match op.clone() {
        FileOp::Mkdir { idx, to } => FileOp::Mkdir { idx, to },
        FileOp::Archive { idx, to, sources } => FileOp::Archive { idx, to, sources },
        FileOp::Move { idx, from, to, .. } => FileOp::Move {
            idx,
            from,
            to,
            sha256: Some(hash),
        },
        FileOp::Copy { idx, from, to, .. } => FileOp::Copy {
            idx,
            from,
            to,
            sha256: Some(hash),
        },
        FileOp::Rename { idx, from, to, .. } => FileOp::Rename {
            idx,
            from,
            to,
            sha256: Some(hash),
        },
        FileOp::Trash {
            idx,
            journal_id,
            from,
            ..
        } => FileOp::Trash {
            idx,
            journal_id,
            from,
            sha256: Some(hash),
        },
    }
}

fn copy_artifact_to_root(
    artifacts: &ArtifactRegistry,
    roots: &RingRoots,
    artifact_id: &str,
    to: &VPath,
) -> RingResult<(u64, String)> {
    let loaded = artifacts
        .get_bytes(artifact_id)
        .map_err(RingError::from)?
        .ok_or_else(|| {
            RingError::not_found("not_found", format!("artifact '{artifact_id}' not found"))
        })?;
    let actual_sha = hex::encode(Sha256::digest(&loaded.bytes));
    if !loaded.metadata.sha256.is_empty()
        && !actual_sha.eq_ignore_ascii_case(&loaded.metadata.sha256)
    {
        return Err(RingError::policy_denied(
            "artifact SHA-256 verification failed",
        ));
    }

    let dst_abs = roots.resolve_write(to)?;
    let mut dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dst_abs)
        .map_err(|e| RingError::io(format!("failed creating destination '{to}': {e}")))?;
    if let Err(e) = dst_file
        .write_all(&loaded.bytes)
        .and_then(|_| dst_file.sync_all())
    {
        drop(dst_file);
        let _ = fs::remove_file(&dst_abs);
        return Err(RingError::io(format!(
            "failed writing destination '{to}': {e}"
        )));
    }
    Ok((loaded.bytes.len() as u64, actual_sha))
}
