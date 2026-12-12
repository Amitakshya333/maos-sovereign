use crate::paths::{canonical_root, resolve_confined_write};
use serde::{Deserialize, Serialize};
use sovereign_types::{Artifact, ArtifactKind, Result, SovereignError};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct LoadedArtifact {
    pub metadata: Artifact,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedIndex {
    artifacts: HashMap<String, Artifact>,
}

/// Persistent table mapping opaque artifact IDs to files strictly inside `<data_dir>/artifacts`.
///
/// Implements `A9`: `GET /api/artifacts/{id}` looks up only by ID in this registry and never
/// accepts client filesystem paths.
pub struct ArtifactRegistry {
    artifacts_dir: PathBuf,
    index_path: PathBuf,
    inner: Mutex<HashMap<String, Artifact>>,
}

impl ArtifactRegistry {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let artifacts_dir_raw = data_dir.join("artifacts");
        let artifacts_dir = canonical_root(&artifacts_dir_raw, true)?;
        let index_path = artifacts_dir.join("index.json");
        let tmp_path = index_path.with_extension("json.tmp");

        if !index_path.exists() && tmp_path.is_file() {
            fs::rename(&tmp_path, &index_path).map_err(|e| {
                SovereignError::Io(format!(
                    "failed recovering artifact index '{}': {e}",
                    index_path.display()
                ))
            })?;
        }

        let inner = if index_path.is_file() {
            let text = fs::read_to_string(&index_path).map_err(|e| {
                SovereignError::Io(format!(
                    "failed reading artifact index '{}': {e}",
                    index_path.display()
                ))
            })?;
            let parsed: PersistedIndex = serde_json::from_str(&text).map_err(|e| {
                SovereignError::InvalidInput(format!(
                    "artifact index '{}' is corrupt: {e}",
                    index_path.display()
                ))
            })?;
            parsed.artifacts
        } else {
            HashMap::new()
        };

        Ok(Self {
            artifacts_dir,
            index_path,
            inner: Mutex::new(inner),
        })
    }

    pub fn artifacts_dir(&self) -> &Path {
        &self.artifacts_dir
    }

    /// Allocate a sanitized destination path strictly inside `<data_dir>/artifacts`.
    pub fn allocate_output_path(&self, stem_hint: &str, ext: &str) -> Result<(String, PathBuf)> {
        let sanitized: String = stem_hint
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let clean_stem = sanitized.trim_matches('_');
        let prefix = if clean_stem.is_empty() {
            "deliverable"
        } else {
            &clean_stem[..clean_stem.len().min(48)]
        };

        let short = Uuid::new_v4().simple().to_string();
        let artifact_id = format!("art_{}_{}", ext.trim_start_matches('.'), &short[..10]);
        let filename = format!("{prefix}_{}.{ext}", &short[..8]);
        let resolved = resolve_confined_write(&self.artifacts_dir, &filename)?;
        Ok((artifact_id, resolved))
    }

    /// Register an artifact file located inside `<data_dir>/artifacts` and persist `index.json`.
    pub fn register(&self, artifact: Artifact, assigned_id: Option<String>) -> Result<Artifact> {
        self.register_for_owner(artifact, assigned_id, None)
    }

    pub fn register_for_owner(
        &self,
        mut artifact: Artifact,
        assigned_id: Option<String>,
        owner_user_id: Option<&str>,
    ) -> Result<Artifact> {
        if let Some(owner) = owner_user_id.map(str::trim).filter(|s| !s.is_empty()) {
            artifact.owner_user_id = Some(owner.to_owned());
        }
        let target = PathBuf::from(&artifact.path);
        let canon_target = fs::canonicalize(&target).map_err(|e| {
            SovereignError::Io(format!(
                "failed canonicalizing registered artifact '{}': {e}",
                target.display()
            ))
        })?;
        if !canon_target.starts_with(&self.artifacts_dir) {
            return Err(SovereignError::PolicyDenied(format!(
                "refusing artifact outside '{}': '{}'",
                self.artifacts_dir.display(),
                canon_target.display()
            )));
        }

        if let Some(id) = assigned_id {
            artifact.id = id;
        } else if artifact.id.trim().is_empty() {
            let ext = match artifact.kind {
                ArtifactKind::Xlsx => "xlsx",
                ArtifactKind::Docx => "docx",
                ArtifactKind::Pptx => "pptx",
                ArtifactKind::Png => "png",
                ArtifactKind::Text => "txt",
            };
            let short = Uuid::new_v4().simple().to_string();
            artifact.id = format!("art_{ext}_{}", &short[..10]);
        }

        let rel_path = canon_target
            .strip_prefix(&self.artifacts_dir)
            .unwrap_or(&canon_target)
            .to_string_lossy()
            .replace('\\', "/");
        artifact.path = format!("artifacts/{rel_path}");

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SovereignError::Internal("artifact registry lock poisoned".into()))?;
        let previous = guard.insert(artifact.id.clone(), artifact.clone());
        if let Err(err) = self.persist_locked(&guard) {
            if let Some(previous) = previous {
                guard.insert(artifact.id.clone(), previous);
            } else {
                guard.remove(&artifact.id);
            }
            return Err(err);
        }
        Ok(artifact)
    }

    /// Look up artifact metadata + bytes strictly by ID (never accepts raw client paths).
    pub fn get_bytes(&self, id: &str) -> Result<Option<LoadedArtifact>> {
        self.get_bytes_inner(id, None, true)
    }

    /// Look up artifact bytes visible to `user_id` (or all artifacts for `is_admin`).
    /// Unowned legacy artifacts (`owner_user_id: None`) remain admin-only.
    pub fn get_bytes_for_caller(
        &self,
        id: &str,
        user_id: &str,
        is_admin: bool,
    ) -> Result<Option<LoadedArtifact>> {
        self.get_bytes_inner(id, Some(user_id), is_admin)
    }

    fn get_bytes_inner(
        &self,
        id: &str,
        caller_user_id: Option<&str>,
        is_admin: bool,
    ) -> Result<Option<LoadedArtifact>> {
        let clean_id = id.trim();
        if clean_id.is_empty()
            || clean_id.contains('/')
            || clean_id.contains('\\')
            || clean_id.contains("..")
        {
            return Ok(None);
        }

        let record = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| SovereignError::Internal("artifact registry lock poisoned".into()))?;
            guard.get(clean_id).cloned()
        };
        let Some(metadata) = record else {
            return Ok(None);
        };
        if !is_admin {
            let allowed = caller_user_id
                .is_some_and(|uid| metadata.owner_user_id.as_deref() == Some(uid));
            if !allowed {
                return Ok(None);
            }
        }

        let rel = metadata
            .path
            .strip_prefix("artifacts/")
            .unwrap_or(metadata.path.as_str());
        let file_path = self.artifacts_dir.join(rel);
        let canon = fs::canonicalize(&file_path).map_err(|e| {
            SovereignError::Io(format!(
                "registered artifact '{clean_id}' missing on disk: {e}"
            ))
        })?;
        if !canon.starts_with(&self.artifacts_dir) {
            return Err(SovereignError::PolicyDenied(format!(
                "artifact '{clean_id}' escaped artifacts directory"
            )));
        }
        let bytes = fs::read(&canon).map_err(|e| {
            SovereignError::Io(format!("failed reading artifact '{clean_id}': {e}"))
        })?;
        Ok(Some(LoadedArtifact { metadata, bytes }))
    }

    pub fn list(&self) -> Vec<Artifact> {
        self.inner
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn list_for_caller(&self, user_id: &str, is_admin: bool) -> Vec<Artifact> {
        self.inner
            .lock()
            .map(|g| {
                g.values()
                    .filter(|a| is_admin || a.owner_user_id.as_deref() == Some(user_id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn persist_locked(&self, map: &HashMap<String, Artifact>) -> Result<()> {
        let payload = serde_json::to_string_pretty(&PersistedIndex {
            artifacts: map.clone(),
        })
        .map_err(|e| SovereignError::Internal(format!("serialize artifact index: {e}")))?;

        let tmp = self.index_path.with_extension("json.tmp");
        fs::write(&tmp, payload).map_err(|e| {
            SovereignError::Io(format!(
                "failed writing artifact index '{}': {e}",
                tmp.display()
            ))
        })?;
        fs::rename(&tmp, &self.index_path).map_err(|e| {
            SovereignError::Io(format!(
                "failed committing artifact index '{}': {e}",
                self.index_path.display()
            ))
        })
    }
}

pub fn content_type_for_kind(kind: &ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ArtifactKind::Docx => {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        }
        ArtifactKind::Pptx => {
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        }
        ArtifactKind::Png => "image/png",
        ArtifactKind::Text => "text/plain; charset=utf-8",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_art_test_{label}_{}_{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn open_rejects_corrupt_index_json() {
        let data_dir = test_temp_dir("corrupt");
        let artifacts_dir = data_dir.join("artifacts");
        fs::create_dir_all(&artifacts_dir).unwrap();
        fs::write(artifacts_dir.join("index.json"), "{ not valid json").unwrap();

        let err = match ArtifactRegistry::open(&data_dir) {
            Ok(_) => panic!("corrupt index.json must fail loudly"),
            Err(err) => err,
        };
        assert!(
            matches!(err, SovereignError::InvalidInput(_)),
            "expected InvalidInput, got: {err}"
        );

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn open_recovers_index_from_tmp_when_main_index_absent() {
        let data_dir = test_temp_dir("recover_tmp");
        let reg = ArtifactRegistry::open(&data_dir).unwrap();
        let (art_id, out_path) = reg.allocate_output_path("recover_note", "txt").unwrap();
        fs::write(&out_path, b"recovered artifact").unwrap();
        reg.register(
            Artifact {
                id: art_id.clone(),
                kind: ArtifactKind::Text,
                path: out_path.to_string_lossy().into_owned(),
                sha256: "abc123".to_owned(),
                owner_user_id: None,
            },
            Some(art_id.clone()),
        )
        .unwrap();
        drop(reg);

        let index_path = data_dir.join("artifacts").join("index.json");
        let tmp_path = index_path.with_extension("json.tmp");
        fs::rename(&index_path, &tmp_path).unwrap();
        assert!(!index_path.exists());

        let reopened = ArtifactRegistry::open(&data_dir).unwrap();
        assert!(index_path.is_file());
        assert!(!tmp_path.exists());
        let loaded = reopened.get_bytes(&art_id).unwrap().unwrap();
        assert_eq!(loaded.bytes, b"recovered artifact");

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn register_failure_preserves_disk_index_and_rolls_back_in_memory_map() {
        let data_dir = test_temp_dir("rollback");
        let reg = ArtifactRegistry::open(&data_dir).unwrap();

        let (id1, path1) = reg.allocate_output_path("first", "txt").unwrap();
        fs::write(&path1, b"first").unwrap();
        reg.register(
            Artifact {
                id: id1.clone(),
                kind: ArtifactKind::Text,
                path: path1.to_string_lossy().into_owned(),
                sha256: "111".to_owned(),
                owner_user_id: None,
            },
            Some(id1.clone()),
        )
        .unwrap();

        let (id2, path2) = reg.allocate_output_path("second", "txt").unwrap();
        fs::write(&path2, b"second").unwrap();
        let tmp_blocker = data_dir.join("artifacts").join("index.json.tmp");
        fs::create_dir(&tmp_blocker).unwrap();

        let err = reg
            .register(
                Artifact {
                    id: id2.clone(),
                    kind: ArtifactKind::Text,
                    path: path2.to_string_lossy().into_owned(),
                    sha256: "222".to_owned(),
                    owner_user_id: None,
                },
                Some(id2.clone()),
            )
            .expect_err("blocking index.json.tmp must fail register");
        assert!(matches!(err, SovereignError::Io(_)));

        let listed = reg.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, id1);
        assert!(reg.get_bytes(&id2).unwrap().is_none());

        fs::remove_dir(&tmp_blocker).unwrap();
        let reopened = ArtifactRegistry::open(&data_dir).unwrap();
        let disk_listed = reopened.list();
        assert_eq!(disk_listed.len(), 1);
        assert_eq!(disk_listed[0].id, id1);

        let _ = fs::remove_dir_all(&data_dir);
    }
}
