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
    pub pdfium_sha256: Option<String>,
    pub ocr_det_model_path: Option<PathBuf>,
    pub ocr_det_model_sha256: Option<String>,
    pub ocr_rec_model_path: Option<PathBuf>,
    pub ocr_rec_model_sha256: Option<String>,
    pub ocr_dict_path: Option<PathBuf>,
    pub ocr_dict_sha256: Option<String>,
    pub ocr_det_limit_side_len: u32,
    pub ocr_det_unclip_ratio: f32,
    pub embeddings_onnx_path: Option<PathBuf>,
    pub embeddings_model_sha256: Option<String>,
    pub embeddings_model_size_bytes: Option<u64>,
    pub embeddings_tokenizer_path: Option<PathBuf>,
    pub embeddings_tokenizer_sha256: Option<String>,
    pub embeddings_tokenizer_size_bytes: Option<u64>,
    pub embeddings_fts_weight: f64,
    pub runtime_context_size: u32,
}

#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    #[serde(default)]
    server: RawServer,
    #[serde(default)]
    runtime: RawRuntime,
    #[serde(default)]
    pdf: RawPdf,
    #[serde(default)]
    ocr: RawOcr,
    #[serde(default)]
    embeddings: RawEmbeddings,
}

#[derive(Debug, Default, Deserialize)]
struct RawRuntime {
    context_size: Option<u32>,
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
    pdfium_sha256: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawOcr {
    det_model_path: Option<String>,
    det_model_sha256: Option<String>,
    rec_model_path: Option<String>,
    rec_model_sha256: Option<String>,
    dict_path: Option<String>,
    dict_sha256: Option<String>,
    det_limit_side_len: Option<u32>,
    det_unclip_ratio: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
struct RawEmbeddings {
    model_onnx_path: Option<String>,
    model_sha256: Option<String>,
    model_size_bytes: Option<u64>,
    tokenizer_json_path: Option<String>,
    tokenizer_sha256: Option<String>,
    tokenizer_size_bytes: Option<u64>,
    fts_weight: Option<f64>,
}

impl SovereignConfig {
    /// Load configuration using precedence:
    /// `--config` -> `SOVEREIGN_CONFIG` -> `./sovereign.toml` -> built-in defaults.
    pub fn load(cli_config: Option<&Path>, cli_data_dir: Option<&Path>) -> Result<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::load_with_exe_dir(cli_config, cli_data_dir, exe_dir.as_deref())
    }

    /// Load configuration while overriding the executable directory used for
    /// installed-bundle resource fallbacks (`web-gui/dist`, `bots`, `assets/templates`).
    pub fn load_with_exe_dir(
        cli_config: Option<&Path>,
        cli_data_dir: Option<&Path>,
        exe_dir: Option<&Path>,
    ) -> Result<Self> {
        let env_cfg = std::env::var("SOVEREIGN_CONFIG")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let env_data = std::env::var("MAOS_DATA_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Self::load_with_env_and_exe(
            cli_config,
            cli_data_dir,
            env_cfg.as_deref(),
            env_data.as_deref(),
            exe_dir,
        )
    }

    /// Resolve `data_dir` using the standard CLI/env/config/platform precedence
    /// without rejecting `workspace_root` overlap (for read-only commands like
    /// `verify-pack --pack-dir`).
    pub fn resolve_data_dir(
        cli_config: Option<&Path>,
        cli_data_dir: Option<&Path>,
    ) -> Result<PathBuf> {
        let cwd = std::env::current_dir().map_err(|e| {
            SovereignError::Io(format!("failed to determine current directory: {e}"))
        })?;
        if let Some(cli_dir) = cli_data_dir {
            return Ok(make_absolute(&cwd, cli_dir));
        }
        if let Ok(env_dir) = std::env::var("MAOS_DATA_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Ok(make_absolute(&cwd, Path::new(trimmed)));
            }
        }
        let env_cfg = std::env::var("SOVEREIGN_CONFIG")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let cfg_candidate = cli_config
            .map(|p| make_absolute(&cwd, p))
            .or_else(|| env_cfg.map(|p| make_absolute(&cwd, &p)))
            .or_else(|| {
                let local = cwd.join("sovereign.toml");
                local.is_file().then_some(local)
            });
        if let Some(cfg_path) = cfg_candidate {
            if let Ok(text) = std::fs::read_to_string(&cfg_path) {
                if let Ok(parsed) = toml::from_str::<RawConfig>(&text) {
                    if let Some(cfg_dir) = parsed
                        .server
                        .data_dir
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let base_dir = cfg_path
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| cwd.clone());
                        return Ok(make_absolute(&base_dir, Path::new(cfg_dir)));
                    }
                }
            }
        }
        Ok(normalize_lexical(&default_data_dir()))
    }

    #[cfg(test)]
    fn load_with_env(
        cli_config: Option<&Path>,
        cli_data_dir: Option<&Path>,
        env_config: Option<&Path>,
        env_data_dir: Option<&str>,
    ) -> Result<Self> {
        Self::load_with_env_and_exe(cli_config, cli_data_dir, env_config, env_data_dir, None)
    }

    fn load_with_env_and_exe(
        cli_config: Option<&Path>,
        cli_data_dir: Option<&Path>,
        env_config: Option<&Path>,
        env_data_dir: Option<&str>,
        exe_dir: Option<&Path>,
    ) -> Result<Self> {
        let cwd = std::env::current_dir().map_err(|e| {
            SovereignError::Io(format!("failed to determine current directory: {e}"))
        })?;

        let explicit_cfg = cli_config
            .map(Path::to_path_buf)
            .or_else(|| env_config.map(Path::to_path_buf));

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

        let data_dir = if let Some(cli_dir) = cli_data_dir {
            make_absolute(&cwd, cli_dir)
        } else if let Some(env_dir) = env_data_dir.map(str::trim).filter(|s| !s.is_empty()) {
            make_absolute(&cwd, Path::new(env_dir))
        } else if let Some(cfg_dir) = raw
            .server
            .data_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            make_absolute(&base_dir, Path::new(cfg_dir))
        } else {
            normalize_lexical(&default_data_dir())
        };

        let bind_host = non_empty_or(raw.server.bind_host, "127.0.0.1");
        let port = raw.server.port.unwrap_or(7341);
        let web_gui_dist = resolve_resource_dir(
            &base_dir,
            raw.server.web_gui_dist.as_deref(),
            "./web-gui/dist",
            exe_dir,
            "web-gui/dist",
        );
        let workspace_root =
            resolve_or_default(&base_dir, raw.server.workspace_root.as_deref(), ".");

        if sovereign_agent::paths_overlap(&data_dir, &workspace_root) {
            return Err(SovereignError::PolicyDenied(format!(
                "configuration rejected: data_dir '{}' and workspace_root '{}' must not overlap (keep data_dir outside workspace_root)",
                data_dir.display(),
                workspace_root.display()
            )));
        }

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
        let bots_dir = resolve_resource_dir(
            &base_dir,
            raw.server.bots_dir.as_deref(),
            "./bots",
            exe_dir,
            "bots",
        );
        let templates_dir = resolve_resource_dir(
            &base_dir,
            raw.server.templates_dir.as_deref(),
            "./assets/templates",
            exe_dir,
            "assets/templates",
        );

        let pdfium_lib_dir = resolve_optional(&base_dir, raw.pdf.pdfium_lib_dir.as_deref());
        let pdfium_sha256 = clean_opt(raw.pdf.pdfium_sha256);
        let ocr_det_model_path = resolve_optional(&base_dir, raw.ocr.det_model_path.as_deref());
        let ocr_det_model_sha256 = clean_opt(raw.ocr.det_model_sha256);
        let ocr_rec_model_path = resolve_optional(&base_dir, raw.ocr.rec_model_path.as_deref());
        let ocr_rec_model_sha256 = clean_opt(raw.ocr.rec_model_sha256);
        let ocr_dict_path = resolve_optional(&base_dir, raw.ocr.dict_path.as_deref());
        let ocr_dict_sha256 = clean_opt(raw.ocr.dict_sha256);
        let embeddings_onnx_path =
            resolve_optional(&base_dir, raw.embeddings.model_onnx_path.as_deref());
        let embeddings_model_sha256 = clean_opt(raw.embeddings.model_sha256);
        let embeddings_model_size_bytes = raw.embeddings.model_size_bytes;
        let embeddings_tokenizer_path =
            resolve_optional(&base_dir, raw.embeddings.tokenizer_json_path.as_deref());
        let embeddings_tokenizer_sha256 = clean_opt(raw.embeddings.tokenizer_sha256);
        let embeddings_tokenizer_size_bytes = raw.embeddings.tokenizer_size_bytes;
        let embeddings_fts_weight = match raw.embeddings.fts_weight {
            Some(w) if w.is_finite() && w >= 0.0 => w,
            Some(w) => {
                return Err(SovereignError::InvalidInput(format!(
                    "invalid [embeddings].fts_weight {w}: must be finite and >= 0.0"
                )));
            }
            None => sovereign_kb::DEFAULT_FTS_WEIGHT,
        };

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
            pdfium_sha256,
            ocr_det_model_path,
            ocr_det_model_sha256,
            ocr_rec_model_path,
            ocr_rec_model_sha256,
            ocr_dict_path,
            ocr_dict_sha256,
            ocr_det_limit_side_len: raw
                .ocr
                .det_limit_side_len
                .unwrap_or(sovereign_ingest::DEFAULT_DET_LIMIT_SIDE_LEN),
            ocr_det_unclip_ratio: raw
                .ocr
                .det_unclip_ratio
                .unwrap_or(sovereign_ingest::DEFAULT_DET_UNCLIP_RATIO),
            embeddings_onnx_path,
            embeddings_model_sha256,
            embeddings_model_size_bytes,
            embeddings_tokenizer_path,
            embeddings_tokenizer_sha256,
            embeddings_tokenizer_size_bytes,
            embeddings_fts_weight,
            runtime_context_size: raw.runtime.context_size.unwrap_or(8192),
        })
    }

    pub fn kb_db_path(&self) -> PathBuf {
        self.data_dir.join("kb.sqlite")
    }

    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("daemon.token")
    }

    /// Resolve the ONNX MiniLM tokenizer path (explicit `[embeddings].tokenizer_json_path`
    /// or sibling `tokenizer.json` beside `model_onnx_path`).
    pub fn resolved_embeddings_tokenizer_path(&self) -> Option<PathBuf> {
        self.embeddings_tokenizer_path.clone().or_else(|| {
            self.embeddings_onnx_path
                .as_ref()
                .and_then(|p| p.parent())
                .map(|dir| dir.join("tokenizer.json"))
        })
    }

    pub fn kb_mode(&self) -> &'static str {
        match (
            &self.embeddings_onnx_path,
            self.resolved_embeddings_tokenizer_path(),
        ) {
            (Some(model), Some(tok)) if model.is_file() && tok.is_file() => "hybrid",
            _ => "fts_only",
        }
    }
}

/// Resolve the default OS per-user application data directory outside `workspace_root`:
/// `%LOCALAPPDATA%\MAOS-Sovereign` on Windows, `$XDG_DATA_HOME/maos-sovereign` (or
/// `~/.local/share/maos-sovereign`) on Linux, and `~/Library/Application Support/maos-sovereign`
/// on macOS.
pub fn default_data_dir() -> PathBuf {
    let env_opt = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    resolve_default_data_dir_for(
        cfg!(windows),
        cfg!(target_os = "macos"),
        env_opt("LOCALAPPDATA").as_deref(),
        env_opt("USERPROFILE").as_deref(),
        env_opt("XDG_DATA_HOME").as_deref(),
        env_opt("HOME").as_deref(),
        &std::env::temp_dir(),
    )
}

fn resolve_default_data_dir_for(
    is_windows: bool,
    is_macos: bool,
    local_appdata: Option<&str>,
    userprofile: Option<&str>,
    xdg_data_home: Option<&str>,
    home: Option<&str>,
    temp_dir: &Path,
) -> PathBuf {
    if is_windows {
        if let Some(local) = local_appdata.map(str::trim).filter(|s| !s.is_empty()) {
            return PathBuf::from(local).join("MAOS-Sovereign");
        }
        if let Some(profile) = userprofile.map(str::trim).filter(|s| !s.is_empty()) {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("MAOS-Sovereign");
        }
        return temp_dir.join("MAOS-Sovereign");
    }

    if is_macos {
        if let Some(xdg) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
            return PathBuf::from(xdg).join("maos-sovereign");
        }
        if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
            return PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("maos-sovereign");
        }
        return temp_dir.join("maos-sovereign");
    }

    if let Some(xdg) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("maos-sovereign");
    }
    if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(h)
            .join(".local")
            .join("share")
            .join("maos-sovereign");
    }
    temp_dir.join("maos-sovereign")
}

fn non_empty_or(opt: Option<String>, fallback: &str) -> String {
    opt.map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn clean_opt(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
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

fn resolve_resource_dir(
    base: &Path,
    raw: Option<&str>,
    default_rel: &str,
    exe_dir: Option<&Path>,
    exe_rel: &str,
) -> PathBuf {
    if let Some(explicit) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        return make_absolute(base, Path::new(explicit));
    }
    let default_path = make_absolute(base, Path::new(default_rel));
    if default_path.is_dir() {
        return default_path;
    }
    if let Some(dir) = exe_dir {
        let bundled = make_absolute(dir, Path::new(exe_rel));
        if bundled.is_dir() {
            return bundled;
        }
    }
    default_path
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_data_dir_resolves_per_platform_outside_repo() {
        let tmp = Path::new("/tmp/fallback");
        assert_eq!(
            resolve_default_data_dir_for(
                true,
                false,
                Some(r"C:\Users\Alice\AppData\Local"),
                Some(r"C:\Users\Alice"),
                None,
                None,
                tmp
            ),
            PathBuf::from(r"C:\Users\Alice\AppData\Local").join("MAOS-Sovereign")
        );
        assert_eq!(
            resolve_default_data_dir_for(
                false,
                false,
                None,
                None,
                Some("/home/alice/.xdg-data"),
                Some("/home/alice"),
                tmp
            ),
            PathBuf::from("/home/alice/.xdg-data").join("maos-sovereign")
        );
        assert_eq!(
            resolve_default_data_dir_for(false, false, None, None, None, Some("/home/alice"), tmp),
            PathBuf::from("/home/alice")
                .join(".local")
                .join("share")
                .join("maos-sovereign")
        );
        assert_eq!(
            resolve_default_data_dir_for(false, true, None, None, None, Some("/Users/alice"), tmp),
            PathBuf::from("/Users/alice")
                .join("Library")
                .join("Application Support")
                .join("maos-sovereign")
        );
    }

    #[test]
    fn load_omitted_data_dir_uses_platform_default_outside_workspace() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_default_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let ws = dir.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg_path = dir.join("sovereign.toml");
        std::fs::write(&cfg_path, "[server]\nworkspace_root = \"./workspace\"\n").unwrap();

        let loaded = SovereignConfig::load_with_env(Some(&cfg_path), None, None, None).unwrap();
        assert_eq!(loaded.data_dir, normalize_lexical(&default_data_dir()));
        assert!(!sovereign_agent::paths_overlap(
            &loaded.data_dir,
            &loaded.workspace_root
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn embeddings_fts_weight_defaults_parses_and_rejects_invalid() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_fts_w_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let ws = dir.join("workspace");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let cfg_default = dir.join("default.toml");
        std::fs::write(
            &cfg_default,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded_default =
            SovereignConfig::load_with_env(Some(&cfg_default), None, None, None).unwrap();
        assert!(
            (loaded_default.embeddings_fts_weight - sovereign_kb::DEFAULT_FTS_WEIGHT).abs() < 1e-12
        );

        let cfg_custom = dir.join("custom.toml");
        std::fs::write(
            &cfg_custom,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[embeddings]\nfts_weight = 2.25\n",
        )
        .unwrap();
        let loaded_custom =
            SovereignConfig::load_with_env(Some(&cfg_custom), None, None, None).unwrap();
        assert!((loaded_custom.embeddings_fts_weight - 2.25).abs() < 1e-12);

        for bad in ["fts_weight = -0.5\n", "fts_weight = nan\n"] {
            let cfg_bad = dir.join("bad.toml");
            std::fs::write(
                &cfg_bad,
                format!(
                    "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[embeddings]\n{bad}"
                ),
            )
            .unwrap();
            let err = SovereignConfig::load_with_env(Some(&cfg_bad), None, None, None).unwrap_err();
            assert!(matches!(err, SovereignError::InvalidInput(_)));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
