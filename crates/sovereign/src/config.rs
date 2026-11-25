use serde::Deserialize;
use sovereign_types::{Result, SovereignError};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};

/// Parsed IPv4 or IPv6 CIDR block used to enforce `--lan` client allow-listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpCidr {
    network: IpAddr,
    prefix: u8,
}

impl IpCidr {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let (addr_str, prefix_opt) = match trimmed.split_once('/') {
            Some((a, p)) => (a.trim(), Some(p.trim())),
            None => (trimmed, None),
        };
        let ip: IpAddr = addr_str.parse().map_err(|e| {
            SovereignError::InvalidInput(format!("invalid CIDR IP '{trimmed}': {e}"))
        })?;
        let max_prefix = match ip {
            IpAddr::V4(_) => 32u8,
            IpAddr::V6(_) => 128u8,
        };
        let prefix = match prefix_opt {
            Some(p) => {
                let parsed: u8 = p.parse().map_err(|e| {
                    SovereignError::InvalidInput(format!("invalid CIDR prefix in '{trimmed}': {e}"))
                })?;
                if parsed > max_prefix {
                    return Err(SovereignError::InvalidInput(format!(
                        "CIDR prefix /{parsed} out of range (max /{max_prefix}) in '{trimmed}'"
                    )));
                }
                parsed
            }
            None => max_prefix,
        };
        Ok(Self {
            network: mask_ip(ip, prefix),
            prefix,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.network, ip) {
            (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => {
                mask_ip(ip, self.prefix) == self.network
            }
            (IpAddr::V4(_), IpAddr::V6(v6)) => {
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    mask_ip(IpAddr::V4(mapped), self.prefix) == self.network
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

fn mask_ip(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let bits = u32::from(v4);
            let mask = if prefix == 0 {
                0u32
            } else {
                !0u32 << (32 - u32::from(prefix))
            };
            IpAddr::V4(Ipv4Addr::from(bits & mask))
        }
        IpAddr::V6(v6) => {
            let bits = u128::from(v6);
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - u32::from(prefix))
            };
            IpAddr::V6(Ipv6Addr::from(bits & mask))
        }
    }
}

/// Loaded configuration resolved relative to the config file or working directory.
#[derive(Debug, Clone)]
pub struct SovereignConfig {
    pub config_path: Option<PathBuf>,
    pub bind_host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub web_gui_dist: PathBuf,
    pub workspace_root: PathBuf,
    pub ingest_roots: Vec<PathBuf>,
    pub lan_allowed_cidrs: Vec<IpCidr>,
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
    #[serde(default)]
    ingest_roots: Vec<String>,
    #[serde(default)]
    lan_allowed_cidrs: Vec<String>,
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
        let ingest_roots = raw
            .server
            .ingest_roots
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| make_absolute(&base_dir, Path::new(s)))
            .collect();
        let lan_allowed_cidrs = raw
            .server
            .lan_allowed_cidrs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(IpCidr::parse)
            .collect::<Result<Vec<_>>>()?;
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
            ingest_roots,
            lan_allowed_cidrs,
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
