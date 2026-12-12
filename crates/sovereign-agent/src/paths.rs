use sovereign_types::{Result, SovereignError};
use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};

/// Canonicalize `root`, creating it if `create_if_missing` is true.
pub fn canonical_root(root: &Path, create_if_missing: bool) -> Result<PathBuf> {
    if create_if_missing && !root.exists() {
        fs::create_dir_all(root).map_err(|e| {
            SovereignError::Io(format!(
                "failed creating root directory '{}': {e}",
                root.display()
            ))
        })?;
    }
    let meta = fs::symlink_metadata(root).map_err(|e| {
        SovereignError::InvalidInput(format!(
            "workspace root '{}' is unavailable: {e}",
            root.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(SovereignError::PolicyDenied(format!(
            "root '{}' must not be a symbolic link",
            root.display()
        )));
    }
    if !meta.is_dir() {
        return Err(SovereignError::InvalidInput(format!(
            "root '{}' is not a directory",
            root.display()
        )));
    }
    fs::canonicalize(root).map_err(|e| {
        SovereignError::Io(format!(
            "failed canonicalizing root '{}': {e}",
            root.display()
        ))
    })
}

/// Resolve and verify an existing file path strictly within `root` (with no deny roots).
pub fn resolve_confined_read(root: &Path, raw: &str) -> Result<PathBuf> {
    resolve_confined_read_with_deny(root, &[], raw)
}

/// Resolve and verify an existing file path strictly within `root` and outside every `deny_roots`.
///
/// Rejects `..` traversal, symlinks/reparse points, UNC/device paths, drive switches,
/// Windows Alternate Data Streams, any path overlapping `deny_roots`, and any canonical path outside `root`.
pub fn resolve_confined_read_with_deny(
    root: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf> {
    let canon_root = canonical_root(root, false)?;
    let candidate = build_checked_candidate(&canon_root, raw)?;

    reject_symlinks_along_path(&canon_root, &candidate)?;
    let canon_target = fs::canonicalize(&candidate).map_err(|e| {
        SovereignError::InvalidInput(format!("cannot access workspace file '{raw}': {e}"))
    })?;

    if !canon_target.starts_with(&canon_root) {
        return Err(SovereignError::PolicyDenied(format!(
            "path '{raw}' escapes allowed root '{}'",
            canon_root.display()
        )));
    }
    ensure_outside_deny_roots(&canon_target, deny_roots, raw)?;

    let meta = fs::symlink_metadata(&canon_target).map_err(|e| {
        SovereignError::InvalidInput(format!(
            "cannot stat file '{}': {e}",
            canon_target.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(SovereignError::PolicyDenied(format!(
            "refusing symlink target '{}'",
            canon_target.display()
        )));
    }
    if !meta.is_file() {
        return Err(SovereignError::InvalidInput(format!(
            "path '{raw}' is not a regular file"
        )));
    }
    Ok(canon_target)
}

/// Resolve and verify an existing directory path strictly within `root` and outside every `deny_roots`.
pub fn resolve_confined_dir_with_deny(
    root: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf> {
    let canon_root = canonical_root(root, false)?;
    let candidate = build_checked_candidate(&canon_root, raw)?;

    reject_symlinks_along_path(&canon_root, &candidate)?;
    let canon_target = fs::canonicalize(&candidate).map_err(|e| {
        SovereignError::InvalidInput(format!("cannot access workspace directory '{raw}': {e}"))
    })?;

    if !canon_target.starts_with(&canon_root) {
        return Err(SovereignError::PolicyDenied(format!(
            "path '{raw}' escapes allowed root '{}'",
            canon_root.display()
        )));
    }
    ensure_outside_deny_roots(&canon_target, deny_roots, raw)?;

    let meta = fs::symlink_metadata(&canon_target).map_err(|e| {
        SovereignError::InvalidInput(format!(
            "cannot stat directory '{}': {e}",
            canon_target.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(SovereignError::PolicyDenied(format!(
            "refusing symlink target '{}'",
            canon_target.display()
        )));
    }
    if !meta.is_dir() {
        return Err(SovereignError::InvalidInput(format!(
            "path '{raw}' is not a directory"
        )));
    }
    Ok(canon_target)
}

/// Resolve and prepare a writable file path strictly within `root` (with no deny roots).
pub fn resolve_confined_write(root: &Path, raw: &str) -> Result<PathBuf> {
    resolve_confined_write_with_deny(root, &[], raw)
}

/// Validate a writable file path strictly within `root` and outside every `deny_roots`
/// without creating any missing parent directories on disk.
pub fn validate_confined_write_with_deny(
    root: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf> {
    resolve_confined_write_inner(root, deny_roots, raw, false)
}

/// Resolve and prepare a writable file path strictly within `root` and outside every `deny_roots`.
///
/// Creates missing intermediate subdirectories inside `root` after verifying every
/// existing ancestor stays inside `root` without symlinks or `deny_roots` overlap.
pub fn resolve_confined_write_with_deny(
    root: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf> {
    resolve_confined_write_inner(root, deny_roots, raw, true)
}

fn resolve_confined_write_inner(
    root: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
    create_parents: bool,
) -> Result<PathBuf> {
    let canon_root = canonical_root(root, true)?;
    let candidate = build_checked_candidate(&canon_root, raw)?;

    if candidate == canon_root {
        return Err(SovereignError::InvalidInput(
            "target path must name a file inside workspace_root, not the root directory".into(),
        ));
    }

    reject_symlinks_along_path(&canon_root, &candidate)?;
    ensure_outside_deny_roots(&candidate, deny_roots, raw)?;

    let parent = candidate.parent().ok_or_else(|| {
        SovereignError::InvalidInput(format!("invalid target path '{raw}' without parent"))
    })?;

    // Verify deepest existing ancestor is canonicalized inside `canon_root` before create_dir_all.
    let mut existing = parent;
    while !existing.exists() {
        existing = existing.parent().ok_or_else(|| {
            SovereignError::PolicyDenied(format!("target '{raw}' escapes workspace_root"))
        })?;
    }
    let existing_canon = fs::canonicalize(existing).map_err(|e| {
        SovereignError::Io(format!(
            "failed canonicalizing ancestor '{}': {e}",
            existing.display()
        ))
    })?;
    if !existing_canon.starts_with(&canon_root) {
        return Err(SovereignError::PolicyDenied(format!(
            "path '{raw}' escapes workspace_root"
        )));
    }
    ensure_outside_deny_roots(&existing_canon, deny_roots, raw)?;

    let file_name = candidate
        .file_name()
        .ok_or_else(|| SovereignError::InvalidInput(format!("target '{raw}' missing file name")))?;

    let final_path = if create_parents {
        fs::create_dir_all(parent).map_err(|e| {
            SovereignError::Io(format!(
                "failed creating parent directory '{}': {e}",
                parent.display()
            ))
        })?;

        reject_symlinks_along_path(&canon_root, &candidate)?;
        let canon_parent = fs::canonicalize(parent).map_err(|e| {
            SovereignError::Io(format!(
                "failed verifying parent '{}': {e}",
                parent.display()
            ))
        })?;
        if !canon_parent.starts_with(&canon_root) {
            return Err(SovereignError::PolicyDenied(format!(
                "parent directory for '{raw}' escapes workspace_root"
            )));
        }
        canon_parent.join(file_name)
    } else {
        let rel_suffix = parent.strip_prefix(existing).map_err(|_| {
            SovereignError::PolicyDenied(format!("path '{raw}' escapes workspace_root"))
        })?;
        existing_canon.join(rel_suffix).join(file_name)
    };

    ensure_outside_deny_roots(&final_path, deny_roots, raw)?;

    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing overwrite of symlink '{}'",
                final_path.display()
            )));
        }
        if meta.is_dir() {
            return Err(SovereignError::InvalidInput(format!(
                "target '{raw}' is a directory"
            )));
        }
    }

    Ok(final_path)
}

/// Resolve an existing file or directory strictly inside one of `allowed_roots` (first root anchors
/// relative paths) and completely disjoint from `deny_roots`.
pub fn resolve_confined_existing_path(
    allowed_roots: &[PathBuf],
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf> {
    if allowed_roots.is_empty() {
        return Err(SovereignError::PolicyDenied(
            "no allowed ingest roots are configured".into(),
        ));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SovereignError::InvalidInput(
            "path must not be empty".into(),
        ));
    }
    let raw_is_abs = Path::new(trimmed).is_absolute();
    let candidate_roots = if raw_is_abs {
        allowed_roots
    } else {
        &allowed_roots[..1]
    };

    let mut last_err = None;
    for root in candidate_roots {
        let canon_root = match canonical_root(root, false) {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        let candidate = match build_checked_candidate(&canon_root, trimmed) {
            Ok(c) => c,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        reject_symlinks_along_path(&canon_root, &candidate)?;
        let canon_target = match fs::canonicalize(&candidate) {
            Ok(p) => p,
            Err(err) if candidate.starts_with(&canon_root) => {
                last_err = Some(SovereignError::InvalidInput(format!(
                    "cannot access path '{raw}': {err}"
                )));
                continue;
            }
            Err(_) => continue,
        };
        if !canon_target.starts_with(&canon_root) {
            continue;
        }

        let meta = fs::symlink_metadata(&canon_target).map_err(|e| {
            SovereignError::InvalidInput(format!(
                "cannot stat path '{}': {e}",
                canon_target.display()
            ))
        })?;
        if meta.file_type().is_symlink() {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing symlink target '{}'",
                canon_target.display()
            )));
        }
        if !meta.is_file() && !meta.is_dir() {
            return Err(SovereignError::InvalidInput(format!(
                "path '{raw}' is not a regular file or directory"
            )));
        }

        ensure_disjoint_from_deny_roots(&canon_target, deny_roots, raw)?;
        return Ok(canon_target);
    }

    Err(last_err.unwrap_or_else(|| {
        SovereignError::PolicyDenied(format!("path '{raw}' is outside configured allowed roots"))
    }))
}

/// Best-effort path normalization resolving existing prefix symlinks without requiring the tail
/// leaf to exist on disk.
pub fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while !cur.exists() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => break,
        }
    }
    let mut base = fs::canonicalize(cur).unwrap_or_else(|_| normalize_lexical_path(&abs));
    if cur.exists() {
        for part in tail.into_iter().rev() {
            base.push(part);
        }
    }
    normalize_lexical_path(&base)
}

pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let norm_a = comparable_path(&canonicalize_best_effort(a));
    let norm_b = comparable_path(&canonicalize_best_effort(b));
    norm_a.starts_with(&norm_b) || norm_b.starts_with(&norm_a)
}

fn ensure_outside_deny_roots(candidate: &Path, deny_roots: &[PathBuf], raw: &str) -> Result<()> {
    let cand_norm = comparable_path(&canonicalize_best_effort(candidate));
    for deny in deny_roots {
        let deny_norm = comparable_path(&canonicalize_best_effort(deny));
        if cand_norm.starts_with(&deny_norm) {
            return Err(SovereignError::PolicyDenied(format!(
                "access to protected path '{raw}' inside '{}' is denied",
                deny.display()
            )));
        }
    }
    Ok(())
}

fn ensure_disjoint_from_deny_roots(
    candidate: &Path,
    deny_roots: &[PathBuf],
    raw: &str,
) -> Result<()> {
    let cand_norm = comparable_path(&canonicalize_best_effort(candidate));
    for deny in deny_roots {
        let deny_norm = comparable_path(&canonicalize_best_effort(deny));
        if cand_norm.starts_with(&deny_norm) || deny_norm.starts_with(&cand_norm) {
            return Err(SovereignError::PolicyDenied(format!(
                "path '{raw}' overlaps protected directory '{}'",
                deny.display()
            )));
        }
    }
    Ok(())
}

fn comparable_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        PathBuf::from(stripped.to_ascii_lowercase().replace('/', "\\"))
    } else {
        PathBuf::from(stripped)
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Produce a clean forward-slash relative display path under `root`.
pub fn relative_display_path(root: &Path, target: &Path) -> String {
    if let (Ok(canon_root), Ok(canon_target)) = (fs::canonicalize(root), fs::canonicalize(target)) {
        if let Ok(rel) = canon_target.strip_prefix(&canon_root) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    target
        .strip_prefix(root)
        .unwrap_or(target)
        .to_string_lossy()
        .replace('\\', "/")
}

fn build_checked_candidate(canon_root: &Path, raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SovereignError::InvalidInput(
            "path must not be empty".into(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(SovereignError::PolicyDenied(
            "NUL byte is not allowed in path".into(),
        ));
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(SovereignError::PolicyDenied(format!(
            "UNC/network path rejected: '{trimmed}'"
        )));
    }

    let raw_path = Path::new(trimmed);
    let root_drive = disk_letter(canon_root);

    for comp in raw_path.components() {
        match comp {
            Component::ParentDir => {
                return Err(SovereignError::PolicyDenied(format!(
                    "parent traversal '..' rejected in path '{trimmed}'"
                )));
            }
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
                    return Err(SovereignError::PolicyDenied(format!(
                        "UNC/device path rejected: '{trimmed}'"
                    )));
                }
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    if let Some(expected) = root_drive {
                        if !drive.eq_ignore_ascii_case(&expected) {
                            return Err(SovereignError::PolicyDenied(format!(
                                "cross-drive path '{trimmed}' rejected (expected drive '{}:')",
                                expected as char
                            )));
                        }
                    } else {
                        return Err(SovereignError::PolicyDenied(format!(
                            "Windows drive path rejected on non-drive workspace: '{trimmed}'"
                        )));
                    }
                }
                Prefix::Verbatim(_) => {
                    return Err(SovereignError::PolicyDenied(format!(
                        "verbatim device prefix rejected: '{trimmed}'"
                    )));
                }
            },
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.contains(':') {
                    return Err(SovereignError::PolicyDenied(format!(
                        "colon / alternate data stream rejected in component '{s}'"
                    )));
                }
            }
            Component::CurDir | Component::RootDir => {}
        }
    }

    if raw_path.is_absolute() {
        Ok(raw_path.to_path_buf())
    } else {
        Ok(canon_root.join(raw_path))
    }
}

fn disk_letter(path: &Path) -> Option<u8> {
    for comp in path.components() {
        if let Component::Prefix(prefix) = comp {
            match prefix.kind() {
                Prefix::Disk(b) | Prefix::VerbatimDisk(b) => return Some(b.to_ascii_uppercase()),
                _ => return None,
            }
        }
    }
    None
}

fn reject_symlinks_along_path(canon_root: &Path, candidate: &Path) -> Result<()> {
    let norm_root = comparable_path(canon_root);
    let norm_cand = comparable_path(candidate);
    let Ok(rel) = norm_cand.strip_prefix(&norm_root) else {
        // When an absolute path was supplied outside canon_root, inspect the deepest
        // existing metadata entry without dereferencing symlink leaves.
        let mut cur = candidate;
        while fs::symlink_metadata(cur).is_err() {
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
        if let Ok(meta) = fs::symlink_metadata(cur) {
            if meta.file_type().is_symlink() {
                return Err(SovereignError::PolicyDenied(format!(
                    "symbolic link rejected at '{}'",
                    cur.display()
                )));
            }
        }
        return Ok(());
    };

    let mut cur = canon_root.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(part) = comp {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(SovereignError::PolicyDenied(format!(
                            "symbolic link rejected at '{}'",
                            cur.display()
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => {
                    return Err(SovereignError::InvalidInput(format!(
                        "failed inspecting path '{}': {e}",
                        cur.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_symlinks_along_path_catches_intermediate_when_root_is_verbatim_windows_style() {
        let tmp = std::env::temp_dir().join(format!(
            "maos_paths_c3_13_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let root = tmp.join("ws");
        let outside = tmp.join("outside");
        let _ = fs::create_dir_all(&root);
        let _ = fs::create_dir_all(&outside);
        fs::write(outside.join("secret.txt"), b"x").unwrap();

        let link = root.join("sub_link");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();

        if linked {
            let canon_root = canonical_root(&root, false).unwrap();
            let plain_cand = root.join("sub_link").join("secret.txt");
            let err = reject_symlinks_along_path(&canon_root, &plain_cand).expect_err(
                "intermediate symlink must be rejected even with plain non-verbatim path",
            );
            assert!(matches!(err, SovereignError::PolicyDenied(_)), "{err:?}");
        }

        // Verify normalized relative traversal directly handles verbatim vs non-verbatim prefixes.
        let fake_canon = Path::new(r"\\?\C:\Temp\Ws");
        let fake_plain = Path::new(r"c:\temp\ws\sub\file.txt");
        assert_eq!(
            comparable_path(fake_plain)
                .strip_prefix(comparable_path(fake_canon))
                .ok(),
            Some(Path::new(r"sub\file.txt"))
        );
        // Existing bug check: raw strip_prefix fails, and must not bypass reject_symlinks_along_path
        // when `reject_symlinks_along_path` receives a dangling/existing leaf inside a plain path.
        let dangling = root.join("dangling_leaf");
        #[cfg(windows)]
        let dangling_ok =
            std::os::windows::fs::symlink_file(root.join("missing_target.txt"), &dangling).is_ok();
        #[cfg(unix)]
        let dangling_ok =
            std::os::unix::fs::symlink(root.join("missing_target.txt"), &dangling).is_ok();
        if dangling_ok {
            let canon_root = canonical_root(&root, false).unwrap();
            let err = reject_symlinks_along_path(&canon_root, &dangling)
                .expect_err("dangling symlink leaf must be rejected");
            assert!(matches!(err, SovereignError::PolicyDenied(_)), "{err:?}");
        }

        let _ = fs::remove_dir_all(&tmp);
    }
}
