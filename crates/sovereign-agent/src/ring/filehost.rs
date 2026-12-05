use crate::ring::roots::RingRoots;
use crate::ring::types::{
    sanitize_display_name, AppliedOp, FileMeta, FileOp, FileTypeFilter, OpKind, OpOutcome,
    RingError, RingResult, RootInfo, SearchOutcome, SearchQuery, SearchSort, VPath,
};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

static FILE_OP_MUTEX: Mutex<()> = Mutex::new(());

const HASH_BUF_BYTES: usize = 1024 * 1024;
const MAX_READ_CAP_BYTES: u64 = 25 * 1024 * 1024;
const MAX_SEARCH_RESULTS: usize = 500;
const MAX_SEARCH_SCANNED: usize = 20_000;
const MAX_SEARCH_DEPTH: usize = 8;
const MAX_CONTENT_SCAN_FILES: usize = 200;
const MAX_CONTENT_SCAN_BYTES: u64 = 1024 * 1024;

/// Host-independent file operations interface (ARCHITECTURE A5).
/// Absolute paths never cross this boundary.
#[async_trait]
pub trait FileHost: Send + Sync {
    /// Named roots this host offers. Absolute paths never leave the host.
    async fn roots(&self) -> RingResult<Vec<RootInfo>>;
    async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>>;
    async fn search(&self, q: &SearchQuery) -> RingResult<SearchOutcome>;
    async fn stat(&self, path: &VPath) -> RingResult<Option<FileMeta>>;
    async fn hash(&self, path: &VPath) -> RingResult<String>;
    /// Bytes for extraction. Caller states a cap; host enforces its own lower cap too.
    async fn read(&self, path: &VPath, max_bytes: u64) -> RingResult<Vec<u8>>;
    /// Apply exactly one journaled op. Returns what actually happened.
    async fn apply(&self, op: &FileOp) -> RingResult<OpOutcome>;
    /// Reverse exactly one applied op, after checking its precondition.
    async fn undo(&self, op: &AppliedOp) -> RingResult<OpOutcome>;
}

#[derive(Debug, Clone)]
pub struct LocalFileHost {
    roots: RingRoots,
    quarantine_dir: PathBuf,
    force_cross_device: bool,
}

impl LocalFileHost {
    pub fn new(roots: RingRoots, quarantine_dir: PathBuf) -> Self {
        Self {
            roots,
            quarantine_dir,
            force_cross_device: false,
        }
    }

    pub fn with_force_cross_device(mut self, force: bool) -> Self {
        self.force_cross_device = force;
        self
    }

    pub fn roots_ref(&self) -> &RingRoots {
        &self.roots
    }

    pub fn quarantine_dir(&self) -> &Path {
        &self.quarantine_dir
    }
}

#[async_trait]
impl FileHost for LocalFileHost {
    async fn roots(&self) -> RingResult<Vec<RootInfo>> {
        Ok(self.roots.root_infos())
    }

    async fn list(&self, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>> {
        let roots = self.roots.clone();
        let dir = dir.clone();
        let depth = depth.clamp(1, 3);
        let limit = limit.clamp(1, MAX_SEARCH_RESULTS);
        run_blocking(move || list_sync(&roots, &dir, depth, limit)).await
    }

    async fn search(&self, q: &SearchQuery) -> RingResult<SearchOutcome> {
        let roots = self.roots.clone();
        let q = q.clone();
        run_blocking(move || search_sync(&roots, &q)).await
    }

    async fn stat(&self, path: &VPath) -> RingResult<Option<FileMeta>> {
        let roots = self.roots.clone();
        let path = path.clone();
        run_blocking(move || stat_sync(&roots, &path)).await
    }

    async fn hash(&self, path: &VPath) -> RingResult<String> {
        let roots = self.roots.clone();
        let path = path.clone();
        run_blocking(move || {
            let abs = roots.resolve_read(&path)?;
            sha256_file(&abs)
        })
        .await
    }

    async fn read(&self, path: &VPath, max_bytes: u64) -> RingResult<Vec<u8>> {
        let roots = self.roots.clone();
        let path = path.clone();
        let cap = max_bytes.min(MAX_READ_CAP_BYTES);
        run_blocking(move || {
            let abs = roots.resolve_read(&path)?;
            let f = File::open(&abs).map_err(|e| map_io_err("open", e))?;
            let mut buf = Vec::new();
            f.take(cap)
                .read_to_end(&mut buf)
                .map_err(|e| map_io_err("read", e))?;
            Ok(buf)
        })
        .await
    }

    async fn apply(&self, op: &FileOp) -> RingResult<OpOutcome> {
        let roots = self.roots.clone();
        let quarantine_dir = self.quarantine_dir.clone();
        let force_cross = self.force_cross_device;
        let op = op.clone();
        run_blocking(move || apply_sync(&roots, &quarantine_dir, force_cross, &op)).await
    }

    async fn undo(&self, op: &AppliedOp) -> RingResult<OpOutcome> {
        let roots = self.roots.clone();
        let quarantine_dir = self.quarantine_dir.clone();
        let force_cross = self.force_cross_device;
        let op = op.clone();
        run_blocking(move || undo_sync(&roots, &quarantine_dir, force_cross, &op)).await
    }
}

async fn run_blocking<F, T>(f: F) -> RingResult<T>
where
    F: FnOnce() -> RingResult<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| RingError::internal(format!("blocking task failed: {e}")))?
}

fn stat_sync(roots: &RingRoots, path: &VPath) -> RingResult<Option<FileMeta>> {
    let Some(abs) = roots.resolve_existing_optional(path)? else {
        return Ok(None);
    };
    let meta = fs::symlink_metadata(&abs).map_err(|e| map_io_err("stat", e))?;
    if meta.file_type().is_symlink() {
        return Err(RingError::policy_denied("symbolic links are not allowed"));
    }
    Ok(Some(metadata_to_file_meta(path.clone(), &meta)))
}

fn list_sync(roots: &RingRoots, dir: &VPath, depth: u8, limit: usize) -> RingResult<Vec<FileMeta>> {
    let root_abs = roots.resolve_dir(dir)?;
    let mut out = Vec::new();
    let mut queue: VecDeque<(PathBuf, VPath, u8)> = VecDeque::new();
    queue.push_back((root_abs, dir.clone(), 0));

    while let Some((cur_abs, cur_vp, cur_depth)) = queue.pop_front() {
        let entries = match fs::read_dir(&cur_abs) {
            Ok(rd) => rd,
            Err(e) => return Err(map_io_err("read_dir", e)),
        };

        let mut children: Vec<(String, PathBuf, fs::Metadata)> = Vec::new();
        for item in entries {
            let entry = match item {
                Ok(e) => e,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if should_skip_entry(&name, &meta) {
                continue;
            }
            children.push((name, path, meta));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, child_abs, meta) in children {
            if out.len() >= limit {
                return Ok(out);
            }
            let Ok(child_vp) = cur_vp.join(&name) else {
                continue;
            };
            let is_dir = meta.is_dir();
            out.push(metadata_to_file_meta(child_vp.clone(), &meta));
            if is_dir && cur_depth + 1 < depth {
                queue.push_back((child_abs, child_vp, cur_depth + 1));
            }
        }
    }

    Ok(out)
}

fn search_sync(roots: &RingRoots, q: &SearchQuery) -> RingResult<SearchOutcome> {
    let start_abs = roots.resolve_dir(&q.root)?;
    let effective_limit = q.limit.clamp(1, MAX_SEARCH_RESULTS);
    let max_depth = if q.recursive { MAX_SEARCH_DEPTH } else { 1 };

    let after_bound = q
        .modified_after
        .as_deref()
        .map(parse_date_bound_start)
        .transpose()?;
    let before_bound = q
        .modified_before
        .as_deref()
        .map(parse_date_bound_end)
        .transpose()?;
    let content_needle = q
        .content_query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let mut matched: Vec<FileMeta> = Vec::new();
    let mut scanned = 0usize;
    let mut walk_truncated = false;
    let mut content_checked = 0usize;

    let mut queue: VecDeque<(PathBuf, VPath, usize)> = VecDeque::new();
    queue.push_back((start_abs, q.root.clone(), 0));

    'walk: while let Some((dir_abs, dir_vp, depth)) = queue.pop_front() {
        let entries = match fs::read_dir(&dir_abs) {
            Ok(rd) => rd,
            Err(e) => return Err(map_io_err("read_dir", e)),
        };

        let mut dir_entries: Vec<(String, PathBuf, fs::Metadata)> = Vec::new();
        for item in entries {
            let Ok(entry) = item else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if should_skip_entry(&name, &meta) {
                continue;
            }
            dir_entries.push((name, path, meta));
        }
        dir_entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, abs, meta) in dir_entries {
            if scanned >= MAX_SEARCH_SCANNED {
                walk_truncated = true;
                break 'walk;
            }
            scanned += 1;

            let Ok(vp) = dir_vp.join(&name) else {
                continue;
            };

            if meta.is_dir() {
                if depth + 1 < max_depth {
                    queue.push_back((abs, vp, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }

            let file_meta = metadata_to_file_meta(vp, &meta);
            if !matches_search_filters(
                &file_meta,
                &abs,
                q,
                after_bound,
                before_bound,
                content_needle.as_deref(),
                &mut content_checked,
            ) {
                continue;
            }
            matched.push(file_meta);
        }
    }

    match q.sort {
        SearchSort::Name => matched.sort_by(|a, b| a.path.cmp(&b.path)),
        SearchSort::ModifiedDesc => matched.sort_by(|a, b| {
            b.modified_ns
                .cmp(&a.modified_ns)
                .then_with(|| a.path.cmp(&b.path))
        }),
        SearchSort::SizeDesc => {
            matched.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)))
        }
    }

    let mut truncated = walk_truncated;
    if matched.len() > effective_limit {
        matched.truncate(effective_limit);
        truncated = true;
    }

    Ok(SearchOutcome {
        files: matched,
        truncated,
        scanned,
    })
}

fn matches_search_filters(
    file: &FileMeta,
    abs: &Path,
    q: &SearchQuery,
    after_bound: Option<i128>,
    before_bound: Option<i128>,
    content_needle: Option<&str>,
    content_checked: &mut usize,
) -> bool {
    if let Some(glob) = q.name_glob.as_deref() {
        if !glob_match_ci(glob, &file.name) {
            return false;
        }
    }
    if let Some(sub) = q.name_contains.as_deref() {
        if !file
            .name
            .to_ascii_lowercase()
            .contains(&sub.to_ascii_lowercase())
        {
            return false;
        }
    }
    if !q.types.is_empty() && !q.types.contains(&classify_ext(&file.ext)) {
        return false;
    }
    if let Some(min_kb) = q.min_size_kb {
        if file.size < min_kb.saturating_mul(1024) {
            return false;
        }
    }
    if let Some(max_kb) = q.max_size_kb {
        if file.size > max_kb.saturating_mul(1024) {
            return false;
        }
    }
    if let Some(after) = after_bound {
        match file.modified_ns {
            Some(ns) if ns >= after => {}
            _ => return false,
        }
    }
    if let Some(before) = before_bound {
        match file.modified_ns {
            Some(ns) if ns <= before => {}
            _ => return false,
        }
    }
    if let Some(needle) = content_needle {
        let kind = classify_ext(&file.ext);
        if !matches!(kind, FileTypeFilter::Txt | FileTypeFilter::Csv) {
            return false;
        }
        if file.size > MAX_CONTENT_SCAN_BYTES || *content_checked >= MAX_CONTENT_SCAN_FILES {
            return false;
        }
        *content_checked += 1;
        let Ok(bytes) = fs::read(abs) else {
            return false;
        };
        let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
        if !text.contains(needle) {
            return false;
        }
    }
    true
}

fn classify_ext(ext: &str) -> FileTypeFilter {
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => FileTypeFilter::Pdf,
        "docx" => FileTypeFilter::Docx,
        "xlsx" => FileTypeFilter::Xlsx,
        "pptx" => FileTypeFilter::Pptx,
        "csv" => FileTypeFilter::Csv,
        "txt" | "md" | "log" | "json" => FileTypeFilter::Txt,
        "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" => FileTypeFilter::Image,
        _ => FileTypeFilter::Other,
    }
}

fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let t: Vec<char> = text.chars().flat_map(|c| c.to_lowercase()).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn parse_date_expr(raw: &str) -> RingResult<NaiveDate> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('-').and_then(|r| r.strip_suffix('d')) {
        let days: i64 = rest
            .parse()
            .map_err(|_| RingError::invalid_input(format!("invalid relative date '{raw}'")))?;
        let today = Local::now().date_naive();
        return Ok(today - chrono::Duration::days(days));
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
        RingError::invalid_input(format!(
            "invalid date '{raw}'; expected YYYY-MM-DD or -<n>d"
        ))
    })
}

fn parse_date_bound_start(raw: &str) -> RingResult<i128> {
    let date = parse_date_expr(raw)?;
    let dt = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| RingError::invalid_input("invalid date start"))?;
    let local_dt = Local
        .from_local_datetime(&dt)
        .earliest()
        .ok_or_else(|| RingError::invalid_input("ambiguous local date"))?;
    Ok(local_dt.timestamp_nanos_opt().unwrap_or(0) as i128)
}

fn parse_date_bound_end(raw: &str) -> RingResult<i128> {
    let date = parse_date_expr(raw)?;
    let dt = date
        .and_hms_nano_opt(23, 59, 59, 999_999_999)
        .ok_or_else(|| RingError::invalid_input("invalid date end"))?;
    let local_dt = Local
        .from_local_datetime(&dt)
        .latest()
        .ok_or_else(|| RingError::invalid_input("ambiguous local date"))?;
    Ok(local_dt.timestamp_nanos_opt().unwrap_or(0) as i128)
}

fn apply_sync(
    roots: &RingRoots,
    quarantine_dir: &Path,
    force_cross: bool,
    op: &FileOp,
) -> RingResult<OpOutcome> {
    let _op_guard = FILE_OP_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match op {
        FileOp::Mkdir { to, .. } => {
            let target_abs = roots.resolve_target_no_create(to)?;
            if let Ok(meta) = fs::symlink_metadata(&target_abs) {
                if meta.is_dir() {
                    return Ok(OpOutcome::Applied {
                        dirs_created: Vec::new(),
                    });
                }
                return Ok(OpOutcome::Conflict {
                    reason: "destination already exists as a file".into(),
                });
            }

            let root_abs = roots.root_path(to.root())?;
            let mut cur = root_abs.clone();
            let mut created = Vec::new();
            let mut acc_rel = String::new();
            for seg in to.rel().split('/') {
                if seg.is_empty() {
                    continue;
                }
                if !acc_rel.is_empty() {
                    acc_rel.push('/');
                }
                acc_rel.push_str(seg);
                cur.push(seg);
                if fs::symlink_metadata(&cur).is_err() {
                    if let Ok(vp) = VPath::from_parts(to.root(), &acc_rel) {
                        created.push(vp);
                    }
                }
            }

            fs::create_dir_all(&target_abs).map_err(|e| map_io_err("mkdir", e))?;
            Ok(OpOutcome::Applied {
                dirs_created: created,
            })
        }
        FileOp::Move { from, to, .. } | FileOp::Rename { from, to, .. } => {
            let src_abs = roots.resolve_read(from)?;
            let dst_abs = roots.resolve_write(to)?;
            if fs::symlink_metadata(&dst_abs).is_ok() {
                return Ok(OpOutcome::Conflict {
                    reason: "destination already exists".into(),
                });
            }
            match move_file_primitive(&src_abs, &dst_abs, force_cross) {
                Ok(()) => Ok(OpOutcome::Applied {
                    dirs_created: Vec::new(),
                }),
                Err(e) => Ok(OpOutcome::Failed {
                    code: e.code.to_owned(),
                    reason: e.message,
                }),
            }
        }
        FileOp::Copy { from, to, .. } => {
            let src_abs = roots.resolve_read(from)?;
            let dst_abs = roots.resolve_write(to)?;
            match copy_file_create_new(&src_abs, &dst_abs) {
                Ok(None) => Ok(OpOutcome::Applied {
                    dirs_created: Vec::new(),
                }),
                Ok(Some(conflict)) => Ok(conflict),
                Err(e) => Ok(OpOutcome::Failed {
                    code: e.code.to_owned(),
                    reason: e.message,
                }),
            }
        }
        FileOp::Trash {
            idx,
            journal_id,
            from,
            ..
        } => {
            let src_abs = roots.resolve_read(from)?;
            let file_name = from
                .file_name()
                .ok_or_else(|| RingError::invalid_input("trash target has no file name"))?;
            let q_dir = quarantine_dir.join(journal_id);
            fs::create_dir_all(&q_dir).map_err(|e| map_io_err("mkdir quarantine", e))?;
            let q_dst = q_dir.join(format!("{idx}__{file_name}"));
            if fs::symlink_metadata(&q_dst).is_ok() {
                return Ok(OpOutcome::Conflict {
                    reason: "quarantine target already exists".into(),
                });
            }
            match move_file_primitive(&src_abs, &q_dst, force_cross) {
                Ok(()) => Ok(OpOutcome::Applied {
                    dirs_created: Vec::new(),
                }),
                Err(e) => Ok(OpOutcome::Failed {
                    code: e.code.to_owned(),
                    reason: e.message,
                }),
            }
        }
        FileOp::Archive { to, sources, .. } => {
            if sources.is_empty() {
                return Err(RingError::invalid_input(
                    "archive requires at least one source",
                ));
            }
            let dst_abs = roots.resolve_write(to)?;
            if fs::symlink_metadata(&dst_abs).is_ok() {
                return Ok(OpOutcome::Conflict {
                    reason: "archive destination already exists".into(),
                });
            }
            match write_and_verify_zip(roots, &dst_abs, sources) {
                Ok(()) => Ok(OpOutcome::Applied {
                    dirs_created: Vec::new(),
                }),
                Err(e) => Ok(OpOutcome::Failed {
                    code: e.code.to_owned(),
                    reason: e.message,
                }),
            }
        }
    }
}

fn undo_sync(
    roots: &RingRoots,
    quarantine_dir: &Path,
    force_cross: bool,
    op: &AppliedOp,
) -> RingResult<OpOutcome> {
    let _op_guard = FILE_OP_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match op.op {
        OpKind::Move | OpKind::Rename => {
            let (Some(from), Some(to)) = (op.from.as_ref(), op.to.as_ref()) else {
                return Err(RingError::internal("move/rename op missing vpaths"));
            };
            let dst_abs = match roots.resolve_read(to) {
                Ok(p) => p,
                Err(_) => {
                    return Ok(OpOutcome::UndoConflict {
                        reason: "destination file is missing".into(),
                    });
                }
            };
            if !verify_size_and_hash(&dst_abs, op.size_bytes, op.sha256.as_deref())? {
                return Ok(OpOutcome::UndoConflict {
                    reason: "destination changed since the move".into(),
                });
            }
            if roots.resolve_existing_optional(from)?.is_some() {
                return Ok(OpOutcome::UndoConflict {
                    reason: "original path is no longer free".into(),
                });
            }
            let src_abs = roots.resolve_write(from)?;
            move_file_primitive(&dst_abs, &src_abs, force_cross)?;
            Ok(OpOutcome::Applied {
                dirs_created: Vec::new(),
            })
        }
        OpKind::Copy => {
            let Some(to) = op.to.as_ref() else {
                return Err(RingError::internal("copy op missing destination"));
            };
            let dst_abs = match roots.resolve_read(to) {
                Ok(p) => p,
                Err(_) => {
                    return Ok(OpOutcome::UndoConflict {
                        reason: "copied file is missing".into(),
                    });
                }
            };
            if !verify_size_and_hash(&dst_abs, op.size_bytes, op.sha256.as_deref())? {
                return Ok(OpOutcome::UndoConflict {
                    reason: "copied file changed since creation".into(),
                });
            }
            let file_name = to
                .file_name()
                .ok_or_else(|| RingError::internal("copy destination has no file name"))?;
            let q_dir = quarantine_dir.join(&op.journal_id);
            fs::create_dir_all(&q_dir).map_err(|e| map_io_err("mkdir quarantine", e))?;
            let q_dst = q_dir.join(format!("{}__undo_{file_name}", op.idx));
            move_file_primitive(&dst_abs, &q_dst, force_cross)?;
            Ok(OpOutcome::Applied {
                dirs_created: Vec::new(),
            })
        }
        OpKind::Mkdir => {
            let Some(to) = op.to.as_ref() else {
                return Err(RingError::internal("mkdir op missing destination"));
            };
            let Some(dir_abs) = roots.resolve_existing_optional(to)? else {
                return Ok(OpOutcome::UndoConflict {
                    reason: "directory is missing".into(),
                });
            };
            let meta = fs::symlink_metadata(&dir_abs).map_err(|e| map_io_err("stat", e))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Ok(OpOutcome::UndoConflict {
                    reason: "target is not a directory".into(),
                });
            }
            let mut entries = fs::read_dir(&dir_abs).map_err(|e| map_io_err("read_dir", e))?;
            if entries.next().is_some() {
                return Ok(OpOutcome::UndoConflict {
                    reason: "directory is not empty".into(),
                });
            }
            fs::remove_dir(&dir_abs).map_err(|e| map_io_err("remove_dir", e))?;
            Ok(OpOutcome::Applied {
                dirs_created: Vec::new(),
            })
        }
        OpKind::Trash => {
            let Some(from) = op.from.as_ref() else {
                return Err(RingError::internal("trash op missing source"));
            };
            let file_name = from
                .file_name()
                .ok_or_else(|| RingError::internal("trash source has no file name"))?;
            let q_src = quarantine_dir
                .join(&op.journal_id)
                .join(format!("{}__{file_name}", op.idx));
            if fs::symlink_metadata(&q_src).is_err() {
                return Ok(OpOutcome::UndoConflict {
                    reason: "quarantine file is missing".into(),
                });
            }
            if !verify_size_and_hash(&q_src, op.size_bytes, op.sha256.as_deref())? {
                return Ok(OpOutcome::UndoConflict {
                    reason: "quarantine file hash mismatch".into(),
                });
            }
            if roots.resolve_existing_optional(from)?.is_some() {
                return Ok(OpOutcome::UndoConflict {
                    reason: "original path is no longer free".into(),
                });
            }
            let src_abs = roots.resolve_write(from)?;
            move_file_primitive(&q_src, &src_abs, force_cross)?;
            let _ = fs::remove_dir(quarantine_dir.join(&op.journal_id));
            Ok(OpOutcome::Applied {
                dirs_created: Vec::new(),
            })
        }
        OpKind::Archive => {
            let Some(to) = op.to.as_ref() else {
                return Err(RingError::internal("archive op missing destination"));
            };
            let dst_abs = match roots.resolve_read(to) {
                Ok(p) => p,
                Err(_) => {
                    return Ok(OpOutcome::UndoConflict {
                        reason: "archive file is missing".into(),
                    });
                }
            };
            if !verify_size_and_hash(&dst_abs, op.size_bytes, op.sha256.as_deref())? {
                return Ok(OpOutcome::UndoConflict {
                    reason: "archive file changed since creation".into(),
                });
            }
            let file_name = to
                .file_name()
                .ok_or_else(|| RingError::internal("archive destination has no file name"))?;
            let q_dir = quarantine_dir.join(&op.journal_id);
            fs::create_dir_all(&q_dir).map_err(|e| map_io_err("mkdir quarantine", e))?;
            let q_dst = q_dir.join(format!("{}__undo_{file_name}", op.idx));
            move_file_primitive(&dst_abs, &q_dst, force_cross)?;
            Ok(OpOutcome::Applied {
                dirs_created: Vec::new(),
            })
        }
        OpKind::Restore => Err(RingError::invalid_input(
            "restore undo is not implemented in this package",
        )),
    }
}

fn write_and_verify_zip(roots: &RingRoots, dst_abs: &Path, sources: &[VPath]) -> RingResult<()> {
    let mut resolved_sources = Vec::with_capacity(sources.len());
    for src in sources {
        let abs = roots.resolve_read(src)?;
        let meta = fs::symlink_metadata(&abs).map_err(|e| map_io_err("stat source", e))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(RingError::invalid_input(format!(
                "archive source '{src}' must be a regular file"
            )));
        }
        let name = src
            .file_name()
            .ok_or_else(|| RingError::invalid_input(format!("source '{src}' missing file name")))?
            .to_owned();
        resolved_sources.push((abs, name));
    }

    let file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst_abs)
    {
        Ok(f) => f,
        Err(e) => return Err(map_io_err("create archive", e)),
    };

    let write_res = (|| -> RingResult<()> {
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut used_names: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (abs, base_name) in &resolved_sources {
            let entry_name = unique_zip_entry_name(base_name, &mut used_names);
            writer
                .start_file(&entry_name, opts)
                .map_err(|e| RingError::io(format!("zip start_file failed: {e}")))?;
            let mut src_f = File::open(abs).map_err(|e| map_io_err("open archive source", e))?;
            std::io::copy(&mut src_f, &mut writer)
                .map_err(|e| RingError::io(format!("zip write failed: {e}")))?;
        }
        let finished = writer
            .finish()
            .map_err(|e| RingError::io(format!("zip finish failed: {e}")))?;
        finished
            .sync_all()
            .map_err(|e| RingError::io(format!("zip sync failed: {e}")))?;

        let verify_file = File::open(dst_abs).map_err(|e| map_io_err("reopen archive", e))?;
        let mut archive = zip::ZipArchive::new(verify_file)
            .map_err(|e| RingError::io(format!("zip verify open failed: {e}")))?;
        if archive.len() != resolved_sources.len() {
            return Err(RingError::io("zip entry count verification mismatch"));
        }
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| RingError::io(format!("zip entry read failed: {e}")))?;
            std::io::copy(&mut entry, &mut std::io::sink())
                .map_err(|e| RingError::io(format!("zip entry CRC verification failed: {e}")))?;
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(dst_abs);
        return Err(e);
    }
    Ok(())
}

fn unique_zip_entry_name(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(base.to_ascii_lowercase()) {
        return base.to_owned();
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, e),
        _ => (base, ""),
    };
    for n in 2..=1000 {
        let candidate = if ext.is_empty() {
            format!("{stem} ({n})")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{base}_{}", used.len())
}

fn verify_size_and_hash(
    path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
) -> RingResult<bool> {
    let meta = fs::symlink_metadata(path).map_err(|e| map_io_err("stat", e))?;
    if let Some(size) = expected_size {
        if meta.len() != size {
            return Ok(false);
        }
    }
    if let Some(expected_hash) = expected_sha256 {
        let actual_hash = sha256_file(path)?;
        if actual_hash != expected_hash {
            return Ok(false);
        }
    }
    Ok(true)
}

fn copy_file_create_new(src: &Path, dst: &Path) -> RingResult<Option<OpOutcome>> {
    let mut dst_file = match OpenOptions::new().write(true).create_new(true).open(dst) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Ok(Some(OpOutcome::Conflict {
                reason: "destination already exists".into(),
            }));
        }
        Err(e) => return Err(map_io_err("create destination", e)),
    };

    let res = (|| -> RingResult<()> {
        let mut src_file = File::open(src).map_err(|e| map_io_err("open source", e))?;
        let mut buf = vec![0u8; HASH_BUF_BYTES];
        loop {
            let n = src_file.read(&mut buf).map_err(|e| map_io_err("read", e))?;
            if n == 0 {
                break;
            }
            dst_file
                .write_all(&buf[..n])
                .map_err(|e| map_io_err("write", e))?;
        }
        dst_file.sync_all().map_err(|e| map_io_err("sync", e))?;
        Ok(())
    })();

    if let Err(e) = res {
        drop(dst_file);
        let _ = fs::remove_file(dst);
        return Err(e);
    }
    Ok(None)
}

pub(crate) fn move_file_primitive(src: &Path, dst: &Path, force_cross: bool) -> RingResult<()> {
    if !force_cross {
        match fs::hard_link(src, dst) {
            Ok(()) => {
                #[cfg(windows)]
                if let Ok(mut perms) = fs::metadata(src).map(|m| m.permissions()) {
                    if perms.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        perms.set_readonly(false);
                        let _ = fs::set_permissions(src, perms);
                    }
                }
                if let Err(e) = fs::remove_file(src) {
                    let _ = fs::remove_file(dst);
                    return Err(map_io_err("remove source after link", e));
                }
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return Err(RingError::io("destination already exists"));
            }
            Err(e) if is_cross_device_error(&e) => {}
            Err(_) => {
                if fs::symlink_metadata(dst).is_ok() {
                    return Err(RingError::io("destination already exists"));
                }
                match fs::rename(src, dst) {
                    Ok(()) => return Ok(()),
                    Err(e) if is_cross_device_error(&e) => {}
                    Err(e) => return Err(map_io_err("rename", e)),
                }
            }
        }
    }

    // Cross-device fallback: copy -> sync_all -> SHA-256 verify -> remove source (A6, P9).
    let src_hash = sha256_file(src)?;
    #[cfg(windows)]
    let src_readonly = fs::metadata(src)
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);

    if let Some(OpOutcome::Conflict { reason }) = copy_file_create_new(src, dst)? {
        return Err(RingError::io(reason));
    }

    let dst_hash = match sha256_file(dst) {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(dst);
            return Err(e);
        }
    };
    if dst_hash != src_hash {
        let _ = fs::remove_file(dst);
        return Err(RingError::io(
            "hash verification failed during cross-device move",
        ));
    }

    #[cfg(windows)]
    if src_readonly {
        #[allow(clippy::permissions_set_readonly_false)]
        if let Ok(mut perms) = fs::metadata(src).map(|m| m.permissions()) {
            perms.set_readonly(false);
            let _ = fs::set_permissions(src, perms);
        }
    }

    if let Err(e) = fs::remove_file(src) {
        let _ = fs::remove_file(dst);
        return Err(map_io_err("remove source after copy", e));
    }

    #[cfg(windows)]
    if src_readonly {
        if let Ok(mut perms) = fs::metadata(dst).map(|m| m.permissions()) {
            perms.set_readonly(true);
            let _ = fs::set_permissions(dst, perms);
        }
    }

    Ok(())
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::CrossesDevices || matches!(err.raw_os_error(), Some(17) | Some(18))
}

fn map_io_err(ctx: &str, err: std::io::Error) -> RingError {
    if err.kind() == ErrorKind::StorageFull || matches!(err.raw_os_error(), Some(28) | Some(112)) {
        return RingError::io("not enough free space");
    }
    if matches!(err.raw_os_error(), Some(32)) {
        return RingError::io("file is in use");
    }
    RingError::io(format!("{ctx}: {err}"))
}

pub fn sha256_file(path: &Path) -> RingResult<String> {
    let mut file = File::open(path).map_err(|e| map_io_err("hash open", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_BYTES];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| map_io_err("hash read", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn should_skip_entry(name: &str, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    if name.starts_with('.') || name.starts_with("~$") {
        return true;
    }
    if name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db") {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        if (meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 {
            return true;
        }
    }
    false
}

fn metadata_to_file_meta(path: VPath, meta: &fs::Metadata) -> FileMeta {
    let raw_name = path.file_name().unwrap_or(path.root());
    let name = sanitize_display_name(raw_name);
    let is_dir = meta.is_dir();
    let ext = if is_dir {
        String::new()
    } else {
        Path::new(raw_name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };

    let (modified, modified_ns) = match meta.modified() {
        Ok(sys_time) => {
            let dt: DateTime<Utc> = sys_time.into();
            let ns = sys_time
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_nanos() as i128);
            (dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), ns)
        }
        Err(_) => ("1970-01-01T00:00:00Z".to_owned(), None),
    };

    FileMeta {
        path,
        name,
        ext,
        size: if is_dir { 0 } else { meta.len() },
        modified,
        modified_ns,
        is_dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_file_primitive_never_overwrites_existing_destination() {
        let dir = std::env::temp_dir().join(format!(
            "maos_c5_18_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.txt");
        let dst = dir.join("dst.txt");
        fs::write(&src, b"NEW_SRC").unwrap();
        fs::write(&dst, b"KEEP_DST").unwrap();

        let err = move_file_primitive(&src, &dst, false)
            .expect_err("move_file_primitive must refuse replacing existing dst");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "KEEP_DST");
        assert_eq!(fs::read_to_string(&src).unwrap(), "NEW_SRC");
        assert!(
            err.message.to_ascii_lowercase().contains("exist"),
            "{err:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
