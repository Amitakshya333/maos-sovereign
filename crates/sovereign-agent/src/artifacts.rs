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

        let inner = if index_path.is_file() {
            let text = fs::read_to_string(&index_path).map_err(|e| {
                SovereignError::Io(format!(
                    "failed reading artifact index '{}': {e}",
                    index_path.display()
                ))
            })?;
            let parsed: PersistedIndex = serde_json::from_str(&text).unwrap_or_default();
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
    pub fn register(
        &self,
        mut artifact: Artifact,
        assigned_id: Option<String>,
    ) -> Result<Artifact> {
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
        guard.insert(artifact.id.clone(), artifact.clone());
        self.persist_locked(&guard)?;
        Ok(artifact)
    }

    /// Look up artifact metadata + bytes strictly by ID (never accepts raw client paths).
    pub fn get_bytes(&self, id: &str) -> Result<Option<LoadedArtifact>> {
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
        if self.index_path.exists() {
            let _ = fs::remove_file(&self.index_path);
        }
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
