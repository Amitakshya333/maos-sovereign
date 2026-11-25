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

/// Resolve and verify an existing file path strictly within `root`.
///
/// Rejects `..` traversal, symlinks/reparse points, UNC/device paths, drive switches,
/// Windows Alternate Data Streams, and any canonical path outside `root`.
pub fn resolve_confined_read(root: &Path, raw: &str) -> Result<PathBuf> {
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

/// Resolve and prepare a writable file path strictly within `root`.
///
/// Creates missing intermediate subdirectories inside `root` after verifying every
/// existing ancestor stays inside `root` without symlinks.
pub fn resolve_confined_write(root: &Path, raw: &str) -> Result<PathBuf> {
    let canon_root = canonical_root(root, true)?;
    let candidate = build_checked_candidate(&canon_root, raw)?;

    if candidate == canon_root {
        return Err(SovereignError::InvalidInput(
            "target path must name a file inside workspace_root, not the root directory".into(),
        ));
    }

    reject_symlinks_along_path(&canon_root, &candidate)?;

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

    let file_name = candidate
        .file_name()
        .ok_or_else(|| SovereignError::InvalidInput(format!("target '{raw}' missing file name")))?;
    let final_path = canon_parent.join(file_name);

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
    let Ok(rel) = candidate.strip_prefix(canon_root) else {
        // When an absolute path was supplied that shares only disk/prefix, verify
        // existing prefixes above or at candidate directly before canonicalization.
        let mut cur = candidate;
        while !cur.exists() {
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
        if cur.exists() {
            let meta = fs::symlink_metadata(cur).map_err(|e| {
                SovereignError::InvalidInput(format!(
                    "failed inspecting path '{}': {e}",
                    cur.display()
                ))
            })?;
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
