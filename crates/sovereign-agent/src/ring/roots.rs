use crate::paths::{
    canonical_root, canonicalize_best_effort, paths_overlap, relative_display_path,
    resolve_confined_existing_path, resolve_confined_read_with_deny,
    resolve_confined_write_with_deny,
};
use crate::ring::types::{is_valid_root_name, RingError, RingResult, RootInfo, VPath};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct RingRoots {
    available: BTreeMap<String, PathBuf>,
    missing: Vec<String>,
    deny_roots: Vec<PathBuf>,
}

/// Windows can place Desktop inside Documents. Both stay usable, like "workspace" inside
/// another root: `to_vpath` picks the innermost one. The same folder twice is still refused.
fn may_nest(a: (&str, &Path), b: (&str, &Path)) -> bool {
    const USER_FOLDERS: &[&str] = &["desktop", "documents", "downloads"];
    USER_FOLDERS.contains(&a.0)
        && USER_FOLDERS.contains(&b.0)
        && !(path_starts_with(a.1, b.1) && path_starts_with(b.1, a.1))
}

impl RingRoots {
    pub fn from_config(
        map: &BTreeMap<String, String>,
        workspace_root: &Path,
        deny_roots: &[PathBuf],
    ) -> RingResult<Self> {
        let mut candidates: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();

        for (name, raw_val) in map {
            if name == "artifact" {
                return Err(RingError::invalid_input("root name 'artifact' is reserved"));
            }
            if !is_valid_root_name(name) {
                return Err(RingError::invalid_input(format!(
                    "invalid ring root name '{name}'"
                )));
            }
            if name == "workspace" {
                continue;
            }
            let val = raw_val.trim();
            if val == "auto" {
                let resolved = match name.as_str() {
                    "desktop" => dirs::desktop_dir(),
                    "downloads" => dirs::download_dir(),
                    "documents" => dirs::document_dir(),
                    _ => {
                        return Err(RingError::invalid_input(format!(
                            "ring root '{name}' cannot use 'auto'; provide an explicit path"
                        )));
                    }
                };
                candidates.insert(name.clone(), resolved);
            } else {
                let path = PathBuf::from(val);
                if !path.is_absolute() {
                    return Err(RingError::invalid_input(format!(
                        "ring root '{name}' path must be absolute"
                    )));
                }
                candidates.insert(name.clone(), Some(path));
            }
        }

        // "workspace" always exists and always equals server.workspace_root (C1, P3).
        candidates.insert("workspace".to_owned(), Some(workspace_root.to_path_buf()));

        let mut available: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut missing: Vec<String> = Vec::new();

        for (name, maybe_path) in candidates {
            let Some(raw_path) = maybe_path else {
                missing.push(name);
                continue;
            };

            for deny in deny_roots {
                if paths_overlap(&raw_path, deny) {
                    return Err(RingError::policy_denied(format!(
                        "ring root '{name}' overlaps a protected directory"
                    )));
                }
            }

            match fs::symlink_metadata(&raw_path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    missing.push(name);
                    continue;
                }
                Err(e) => {
                    return Err(RingError::io(format!(
                        "failed inspecting ring root '{name}': {e}"
                    )));
                }
                Ok(_) => {}
            }

            let canon = canonical_root(&raw_path, false).map_err(RingError::from)?;
            for deny in deny_roots {
                if paths_overlap(&canon, deny) {
                    return Err(RingError::policy_denied(format!(
                        "ring root '{name}' overlaps a protected directory"
                    )));
                }
            }

            available.insert(name, canon);
        }

        // Two roots may not overlap each other, except "workspace" (P3) and nested user folders.
        let names: Vec<String> = available.keys().cloned().collect();
        for i in 0..names.len() {
            for j in (i + 1)..names.len() {
                let a = &names[i];
                let b = &names[j];
                if a == "workspace" || b == "workspace" {
                    continue;
                }
                if paths_overlap(&available[a], &available[b])
                    && !may_nest((a, &available[a]), (b, &available[b]))
                {
                    return Err(RingError::invalid_input(format!(
                        "ring roots '{a}' and '{b}' overlap"
                    )));
                }
            }
        }

        let canon_denies = deny_roots
            .iter()
            .map(|p| canonicalize_best_effort(p))
            .collect();

        Ok(Self {
            available,
            missing,
            deny_roots: canon_denies,
        })
    }

    pub fn available_names(&self) -> Vec<String> {
        self.available.keys().cloned().collect()
    }

    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    pub fn root_infos(&self) -> Vec<RootInfo> {
        let mut out: Vec<RootInfo> = self
            .available
            .keys()
            .map(|name| RootInfo {
                name: name.clone(),
                available: true,
            })
            .collect();
        for name in &self.missing {
            out.push(RootInfo {
                name: name.clone(),
                available: false,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn parse(&self, raw: &str) -> RingResult<VPath> {
        let vp = VPath::parse_syntax(raw)?;
        if !self.available.contains_key(vp.root()) {
            return Err(RingError::root_unavailable(format!(
                "root '{}' is not available",
                vp.root()
            )));
        }
        Ok(vp)
    }

    pub fn root_path(&self, root_name: &str) -> RingResult<&PathBuf> {
        self.available.get(root_name).ok_or_else(|| {
            RingError::root_unavailable(format!("root '{root_name}' is not available"))
        })
    }

    pub fn resolve_read(&self, vpath: &VPath) -> RingResult<PathBuf> {
        let root_abs = self.root_path(vpath.root())?;
        if vpath.rel().is_empty() {
            return Err(RingError::invalid_input(format!(
                "virtual path '{vpath}' names a directory, not a file"
            )));
        }
        resolve_confined_read_with_deny(root_abs, &self.deny_roots, vpath.rel())
            .map_err(RingError::from)
    }

    pub fn resolve_write(&self, vpath: &VPath) -> RingResult<PathBuf> {
        let root_abs = self.root_path(vpath.root())?;
        if vpath.rel().is_empty() {
            return Err(RingError::invalid_input(format!(
                "virtual path '{vpath}' names the root directory"
            )));
        }
        resolve_confined_write_with_deny(root_abs, &self.deny_roots, vpath.rel())
            .map_err(RingError::from)
    }

    /// Resolve a target path for writing WITHOUT creating parent directories.
    /// Used when inspecting or validating destinations before executing `mkdir` / `move` / `copy`.
    pub fn resolve_target_no_create(&self, vpath: &VPath) -> RingResult<PathBuf> {
        let root_abs = self.root_path(vpath.root())?;
        if vpath.rel().is_empty() {
            return Err(RingError::invalid_input(format!(
                "virtual path '{vpath}' names the root directory"
            )));
        }
        let canon_root = canonical_root(root_abs, false).map_err(RingError::from)?;
        let candidate = join_relative_checked(&canon_root, vpath.rel())?;
        check_ancestors_no_symlinks(&canon_root, &candidate, &self.deny_roots)?;
        Ok(candidate)
    }

    pub fn resolve_dir(&self, vpath: &VPath) -> RingResult<PathBuf> {
        let root_abs = self.root_path(vpath.root())?;
        let canon_root = canonical_root(root_abs, false).map_err(RingError::from)?;
        if vpath.rel().is_empty() {
            return Ok(canon_root);
        }
        let resolved = resolve_confined_existing_path(&[canon_root], &self.deny_roots, vpath.rel())
            .map_err(RingError::from)?;
        let meta = fs::symlink_metadata(&resolved)
            .map_err(|e| RingError::io(format!("cannot stat '{vpath}': {e}")))?;
        if !meta.is_dir() {
            return Err(RingError::invalid_input(format!(
                "path '{vpath}' is not a directory"
            )));
        }
        Ok(resolved)
    }

    /// Stat-oriented resolution: returns `Ok(None)` when the path does not exist yet,
    /// while still failing on symlinks, deny-root overlap, or bad syntax.
    pub fn resolve_existing_optional(&self, vpath: &VPath) -> RingResult<Option<PathBuf>> {
        let root_abs = self.root_path(vpath.root())?;
        let canon_root = canonical_root(root_abs, false).map_err(RingError::from)?;
        if vpath.rel().is_empty() {
            return Ok(Some(canon_root));
        }
        let candidate = join_relative_checked(&canon_root, vpath.rel())?;
        check_ancestors_no_symlinks(&canon_root, &candidate, &self.deny_roots)?;

        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(RingError::io(format!("cannot stat '{vpath}': {e}"))),
            Ok(_) => {
                let resolved =
                    resolve_confined_existing_path(&[canon_root], &self.deny_roots, vpath.rel())
                        .map_err(RingError::from)?;
                Ok(Some(resolved))
            }
        }
    }

    pub fn to_vpath(&self, abs: &Path) -> RingResult<VPath> {
        let target = canonicalize_best_effort(abs);
        let mut best: Option<(&str, &PathBuf, usize)> = None;

        for (name, root_abs) in &self.available {
            let root_norm = canonicalize_best_effort(root_abs);
            if path_starts_with(&target, &root_norm) {
                let len = root_norm.as_os_str().len();
                if best.map(|(_, _, blen)| len > blen).unwrap_or(true) {
                    best = Some((name.as_str(), root_abs, len));
                }
            }
        }

        let Some((name, root_abs, _)) = best else {
            return Err(RingError::root_unavailable(
                "path is outside all configured ring roots",
            ));
        };

        let rel = relative_display_path(root_abs, &target);
        if rel == target.to_string_lossy().replace('\\', "/") && target != *root_abs {
            // Fallback when canonicalize couldn't run on a non-existent leaf.
            let root_norm = canonicalize_best_effort(root_abs);
            let stripped = strip_prefix_case_aware(&target, &root_norm)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            return VPath::from_parts(name, &stripped);
        }
        if target == canonicalize_best_effort(root_abs) {
            return VPath::from_parts(name, "");
        }
        VPath::from_parts(name, &rel)
    }
}

fn join_relative_checked(canon_root: &Path, rel: &str) -> RingResult<PathBuf> {
    let mut out = canon_root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') || seg.contains('\\') {
            return Err(RingError::invalid_input(format!(
                "invalid relative path '{rel}'"
            )));
        }
        out.push(seg);
    }
    Ok(out)
}

fn check_ancestors_no_symlinks(
    canon_root: &Path,
    candidate: &Path,
    deny_roots: &[PathBuf],
) -> RingResult<()> {
    let rel = candidate
        .strip_prefix(canon_root)
        .map_err(|_| RingError::policy_denied("path escapes allowed root"))?;

    let mut cur = canon_root.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(part) = comp {
            cur.push(part);
            for deny in deny_roots {
                if paths_overlap(&cur, deny) {
                    return Err(RingError::policy_denied(
                        "access to protected directory is denied",
                    ));
                }
            }
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(RingError::policy_denied(
                            "symbolic links and junctions are not permitted",
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => {
                    return Err(RingError::io(format!("failed inspecting path: {e}")));
                }
            }
        }
    }
    Ok(())
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    strip_prefix_case_aware(path, base).is_some()
}

fn strip_prefix_case_aware(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(rest) = path.strip_prefix(base) {
        return Some(rest.to_path_buf());
    }
    if cfg!(windows) {
        let p_str = path.to_string_lossy();
        let b_str = base.to_string_lossy();
        let p_clean = p_str.strip_prefix(r"\\?\").unwrap_or(&p_str);
        let b_clean = b_str.strip_prefix(r"\\?\").unwrap_or(&b_str);
        let p_low = p_clean.to_ascii_lowercase().replace('/', "\\");
        let b_low = b_clean
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
            .replace('/', "\\");
        if p_low == b_low {
            return Some(PathBuf::new());
        }
        let prefix = format!("{b_low}\\");
        if p_low.starts_with(&prefix) {
            return Some(PathBuf::from(&p_clean[prefix.len()..]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_inside_documents_keeps_both_folders() {
        let base = std::env::temp_dir().join(format!("maos_nest_{}", uuid::Uuid::new_v4()));
        let (docs, desk) = (base.join("Documents"), base.join("Documents/Desktop"));
        let (work, secret) = (base.join("work"), base.join("Documents/Desktop/secret"));
        for dir in [&desk, &work, &secret] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(desk.join("a.txt"), b"a").unwrap();
        let roots = |list: &[(&str, &Path)], deny: &[PathBuf]| {
            let map = list
                .iter()
                .map(|(name, path)| ((*name).to_owned(), path.display().to_string()))
                .collect();
            RingRoots::from_config(&map, &work, deny)
        };
        let both = roots(&[("desktop", &desk), ("documents", &docs)], &[]).unwrap();
        assert_eq!(
            both.available_names(),
            ["desktop", "documents", "workspace"]
        );
        let path = both.to_vpath(&desk.join("a.txt")).unwrap();
        assert_eq!(path.as_str(), "desktop:/a.txt");
        // The same folder twice, other folders, and protected folders are refused as before.
        assert!(roots(&[("desktop", &docs), ("documents", &docs)], &[]).is_err());
        assert!(roots(&[("projects", &desk), ("documents", &docs)], &[]).is_err());
        let nested = [("desktop", desk.as_path()), ("documents", docs.as_path())];
        assert!(roots(&nested, std::slice::from_ref(&secret)).is_err());
        fs::remove_dir_all(&base).unwrap();
    }
}
