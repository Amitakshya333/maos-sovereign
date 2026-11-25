use serde::Deserialize;
use sovereign_types::{Result, SovereignError};
use std::path::{Component, Path, PathBuf};

/// Loaded configuration resolved relative to the config file or working directory.
#[derive(Debug, Clone)]
pub struct SovereignConfig {
    pub config_path: Option<PathBuf>,
    pub bind_host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub web_gui_dist: PathBuf,
    pub workspace_root: PathBuf,
    pub bots_dir: PathBuf,
    pub templates_dir: PathBuf,
    pub pdfium_lib_dir: Option<PathBuf>,
    pub ocr_det_model_path: Option<PathBuf>,
    pub ocr_rec_model_path: Option<PathBuf>,
    pub ocr_dict_path: Option<PathBuf>,
    pub ocr_det_limit_side_len: u32,
    pub ocr_det_unclip_ratio: f32,
    pub embeddings_onnx_path: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    #[serde(default)]
    server: RawServer,
    #[serde(default)]
    pdf: RawPdf,
    #[serde(default)]
    ocr: RawOcr,
    #[serde(default)]
    embeddings: RawEmbeddings,
}

#[derive(Debug, Default, Deserialize)]
struct RawServer {
    bind_host: Option<String>,
    port: Option<u16>,
    data_dir: Option<String>,
    web_gui_dist: Option<String>,
    workspace_root: Option<String>,
    bots_dir: Option<String>,
    templates_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawPdf {
    pdfium_lib_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawOcr {
    det_model_path: Option<String>,
    rec_model_path: Option<String>,
    dict_path: Option<String>,
    det_limit_side_len: Option<u32>,
    det_unclip_ratio: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
struct RawEmbeddings {
    model_onnx_path: Option<String>,
}

impl SovereignConfig {
    /// Load configuration using precedence:
    /// `--config` -> `SOVEREIGN_CONFIG` -> `./sovereign.toml` -> built-in defaults.
    pub fn load(cli_config: Option<&Path>, cli_data_dir: Option<&Path>) -> Result<Self> {
        let cwd = std::env::current_dir().map_err(|e| {
            SovereignError::Io(format!("failed to determine current directory: {e}"))
        })?;

        let explicit_cfg = cli_config.map(Path::to_path_buf).or_else(|| {
            std::env::var("SOVEREIGN_CONFIG")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });

        let (config_path, raw) = match explicit_cfg {
            Some(path) => {
                let abs = make_absolute(&cwd, &path);
                let text = std::fs::read_to_string(&abs).map_err(|e| {
                    SovereignError::Io(format!("failed to read config '{}': {e}", abs.display()))
                })?;
                let parsed: RawConfig = toml::from_str(&text).map_err(|e| {
                    SovereignError::InvalidInput(format!(
                        "invalid TOML in config '{}': {e}",
                        abs.display()
                    ))
                })?;
                (Some(abs), parsed)
            }
            None => {
                let local = cwd.join("sovereign.toml");
                if local.is_file() {
                    let text = std::fs::read_to_string(&local).map_err(|e| {
                        SovereignError::Io(format!(
                            "failed to read config '{}': {e}",
                            local.display()
                        ))
                    })?;
                    let parsed: RawConfig = toml::from_str(&text).map_err(|e| {
                        SovereignError::InvalidInput(format!(
                            "invalid TOML in config '{}': {e}",
                            local.display()
                        ))
                    })?;
                    (Some(local), parsed)
                } else {
                    (None, RawConfig::default())
                }
            }
        };

        let base_dir = config_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cwd.clone());

        let env_data_dir = std::env::var("MAOS_DATA_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let data_dir = if let Some(cli_dir) = cli_data_dir {
            make_absolute(&cwd, cli_dir)
        } else if let Some(env_dir) = env_data_dir {
            make_absolute(&cwd, Path::new(&env_dir))
        } else {
            resolve_or_default(&base_dir, raw.server.data_dir.as_deref(), "./data")
        };

        let bind_host = non_empty_or(raw.server.bind_host, "127.0.0.1");
        let port = raw.server.port.unwrap_or(7341);
        let web_gui_dist = resolve_or_default(
            &base_dir,
            raw.server.web_gui_dist.as_deref(),
            "./web-gui/dist",
        );
        let workspace_root =
            resolve_or_default(&base_dir, raw.server.workspace_root.as_deref(), ".");
        let bots_dir = resolve_or_default(&base_dir, raw.server.bots_dir.as_deref(), "./bots");
        let templates_dir = resolve_or_default(
            &base_dir,
            raw.server.templates_dir.as_deref(),
            "./assets/templates",
        );

        let pdfium_lib_dir = resolve_optional(&base_dir, raw.pdf.pdfium_lib_dir.as_deref());
        let ocr_det_model_path = resolve_optional(&base_dir, raw.ocr.det_model_path.as_deref());
        let ocr_rec_model_path = resolve_optional(&base_dir, raw.ocr.rec_model_path.as_deref());
        let ocr_dict_path = resolve_optional(&base_dir, raw.ocr.dict_path.as_deref());
        let embeddings_onnx_path =
            resolve_optional(&base_dir, raw.embeddings.model_onnx_path.as_deref());

        Ok(Self {
            config_path,
            bind_host,
            port,
            data_dir,
            web_gui_dist,
            workspace_root,
            bots_dir,
            templates_dir,
            pdfium_lib_dir,
            ocr_det_model_path,
            ocr_rec_model_path,
            ocr_dict_path,
            ocr_det_limit_side_len: raw
                .ocr
                .det_limit_side_len
                .unwrap_or(sovereign_ingest::DEFAULT_DET_LIMIT_SIDE_LEN),
            ocr_det_unclip_ratio: raw
                .ocr
                .det_unclip_ratio
                .unwrap_or(sovereign_ingest::DEFAULT_DET_UNCLIP_RATIO),
            embeddings_onnx_path,
        })
    }

    pub fn kb_db_path(&self) -> PathBuf {
        self.data_dir.join("kb.sqlite")
    }

    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("daemon.token")
    }

    pub fn kb_mode(&self) -> &'static str {
        match &self.embeddings_onnx_path {
            Some(p) if p.is_file() => "hybrid",
            _ => "fts_only",
        }
    }
}

fn non_empty_or(opt: Option<String>, fallback: &str) -> String {
    opt.map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn resolve_optional(base: &Path, raw: Option<&str>) -> Option<PathBuf> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(make_absolute(base, Path::new(trimmed)))
    }
}

fn resolve_or_default(base: &Path, raw: Option<&str>, default_rel: &str) -> PathBuf {
    let chosen = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_rel);
    make_absolute(base, Path::new(chosen))
}

fn make_absolute(base: &Path, raw: &Path) -> PathBuf {
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    };
    normalize_lexical(&joined)
}

fn normalize_lexical(path: &Path) -> PathBuf {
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
