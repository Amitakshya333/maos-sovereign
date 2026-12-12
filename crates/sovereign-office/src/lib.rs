#![forbid(unsafe_code)]

//! Deterministic Office deliverable generator (xlsx, docx, pptx).

mod docx;
mod pptx;
pub mod templates;
mod validate;
mod xlsx;
mod xml;

use sha2::{Digest, Sha256};
use sovereign_types::{
    Artifact, ArtifactKind, DocxSpec, OfficeWriter, PptxSpec, Result, SovereignError, XlsxSpec,
};
use std::path::{Path, PathBuf};

pub use validate::{validate_ooxml, validate_ooxml_bytes};

pub fn office_stub_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Deterministic OOXML Office deliverable writer implementing [`OfficeWriter`].
#[derive(Debug, Clone)]
pub struct SovereignOfficeWriter {
    templates_dir: PathBuf,
}

impl Default for SovereignOfficeWriter {
    fn default() -> Self {
        Self::new("assets/templates")
    }
}

impl SovereignOfficeWriter {
    /// Creates a writer that loads `base.docx` and `base.pptx` from `templates_dir`
    /// (falling back to embedded template bytes if the directory is absent).
    pub fn new(templates_dir: impl Into<PathBuf>) -> Self {
        Self {
            templates_dir: templates_dir.into(),
        }
    }

    pub fn templates_dir(&self) -> &Path {
        &self.templates_dir
    }
}

impl OfficeWriter for SovereignOfficeWriter {
    fn write_xlsx(&self, spec: &XlsxSpec, out: &Path) -> Result<Artifact> {
        xlsx::write_xlsx_impl(spec, out)
    }

    fn write_docx(&self, spec: &DocxSpec, out: &Path) -> Result<Artifact> {
        docx::write_docx_impl(&self.templates_dir, spec, out)
    }

    fn write_pptx(&self, spec: &PptxSpec, out: &Path) -> Result<Artifact> {
        pptx::write_pptx_impl(&self.templates_dir, spec, out)
    }
}

pub(crate) fn artifact_from_file(kind: ArtifactKind, out: &Path) -> Result<Artifact> {
    let bytes = std::fs::read(out).map_err(|e| {
        SovereignError::Io(format!(
            "failed reading generated artifact '{}': {e}",
            out.display()
        ))
    })?;
    Ok(build_artifact(kind, out, &bytes))
}

pub(crate) fn artifact_from_bytes(
    kind: ArtifactKind,
    out: &Path,
    bytes: &[u8],
) -> Result<Artifact> {
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                SovereignError::Io(format!(
                    "failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
    }
    std::fs::write(out, bytes).map_err(|e| {
        SovereignError::Io(format!(
            "failed writing generated artifact '{}': {e}",
            out.display()
        ))
    })?;
    Ok(build_artifact(kind, out, bytes))
}

fn build_artifact(kind: ArtifactKind, out: &Path, bytes: &[u8]) -> Artifact {
    let digest = Sha256::digest(bytes);
    let sha256 = hex::encode(digest);
    let prefix = match kind {
        ArtifactKind::Xlsx => "xlsx",
        ArtifactKind::Docx => "docx",
        ArtifactKind::Pptx => "pptx",
        ArtifactKind::Png => "png",
        ArtifactKind::Text => "txt",
    };
    Artifact {
        id: format!("{prefix}_{}", &sha256[..12]),
        kind,
        path: out.to_string_lossy().into_owned(),
        sha256,
        owner_user_id: None,
    }
}
