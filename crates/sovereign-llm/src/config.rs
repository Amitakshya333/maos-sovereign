use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_types::{ModelRole, Result, SovereignError};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const DEFAULT_CODE_CONTEXT_WINDOW: u32 = 16_384;
pub const MIN_CODE_CONTEXT_WINDOW: u32 = 4_096;
pub const MAX_CODE_CONTEXT_WINDOW: u32 = 32_768;

/// Runtime and model registry configuration parsed from `sovereign.toml`.
#[derive(Debug, Clone)]
pub struct LlmRuntimeConfig {
    pub data_dir: PathBuf,
    pub llama_server_bin: Option<PathBuf>,
    pub llama_server_sha256: Option<String>,
    pub context_size: u32,
    pub code_context_window: u32,
    pub parallel_slots: u32,
    pub gpu_layers: i32,
    pub vlm_image_min_tokens: u32,
    pub cache_prompt: bool,
    pub draft_model_path: Option<PathBuf>,
    pub startup_timeout_ms: u64,
    pub registry: ModelRegistry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub role: ModelRole,
    pub model_path: PathBuf,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
    pub mmproj_path: Option<PathBuf>,
    pub mmproj_size_bytes: Option<u64>,
    pub mmproj_sha256: Option<String>,
    #[serde(default)]
    pub supports_thinking: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ModelRegistry {
    pub code: Option<ModelEntry>,
    pub reasoning: Option<ModelEntry>,
    pub vision: Option<ModelEntry>,
    pub extra: Vec<ModelEntry>,
}

/// Infer thinking capability from standard local model families when `supports_thinking` is omitted.
pub fn infer_supports_thinking(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    lower.contains("gemma4")
        || lower.contains("gemma-4")
        || lower.contains("qwen3")
        || lower.contains("deepseek-r1")
        || lower.contains("qwq")
}

impl ModelRegistry {
    /// Return all configured models across primary roles and `[[models.extra]]`.
    pub fn all_entries(&self) -> Vec<&ModelEntry> {
        let mut out = Vec::new();
        if let Some(ref e) = self.reasoning {
            out.push(e);
        }
        if let Some(ref e) = self.code {
            out.push(e);
        }
        if let Some(ref e) = self.vision {
            out.push(e);
        }
        for e in &self.extra {
            out.push(e);
        }
        out
    }

    /// Resolve an explicit user-selected model ID across primary roles and `extra`.
    pub fn resolve_by_id(&self, model_id: &str) -> Result<&ModelEntry> {
        let needle = model_id.trim();
        self.all_entries()
            .into_iter()
            .find(|e| e.id == needle)
            .ok_or_else(|| {
                SovereignError::Unavailable(format!(
                    "model '{needle}' is not configured in sovereign.toml"
                ))
            })
    }

    /// Resolve the configured model for `role` (`Reasoning` falls back to `Code` per §3).
    pub fn resolve(&self, role: ModelRole) -> Result<&ModelEntry> {
        match role {
            ModelRole::Vision => self.vision.as_ref().ok_or_else(|| {
                SovereignError::Unavailable(
                    "vision model is not configured in sovereign.toml".into(),
                )
            }),
            ModelRole::Code => self.code.as_ref().ok_or_else(|| {
                SovereignError::Unavailable("code model is not configured in sovereign.toml".into())
            }),
            ModelRole::Reasoning => {
                self.reasoning
                    .as_ref()
                    .or(self.code.as_ref())
                    .ok_or_else(|| {
                        SovereignError::Unavailable(
                            "neither reasoning nor code model is configured in sovereign.toml"
                                .into(),
                        )
                    })
            }
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawTomlConfig {
    #[serde(default)]
    server: RawServerSection,
    #[serde(default)]
    runtime: RawRuntimeSection,
    #[serde(default)]
    models: RawModelsSection,
    #[serde(default)]
    code: Option<RawCodeSection>,
}

#[derive(Debug, Default, Deserialize)]
struct RawCodeSection {
    context_window: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct RawServerSection {
    data_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRuntimeSection {
    llama_server_bin: Option<String>,
    llama_server_sha256: Option<String>,
    context_size: Option<u32>,
    parallel_slots: Option<u32>,
    gpu_layers: Option<i32>,
    vlm_image_min_tokens: Option<u32>,
    cache_prompt: Option<bool>,
    draft_model_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawModelsSection {
    code: Option<RawModelEntry>,
    reasoning: Option<RawModelEntry>,
    vision: Option<RawModelEntry>,
    #[serde(default)]
    extra: Vec<RawModelEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawModelEntry {
    id: String,
    #[serde(default)]
    role: Option<ModelRole>,
    model_path: String,
    size_bytes: Option<u64>,
    sha256: Option<String>,
    mmproj_path: Option<String>,
    mmproj_size_bytes: Option<u64>,
    mmproj_sha256: Option<String>,
    #[serde(default)]
    supports_thinking: Option<bool>,
}

impl LlmRuntimeConfig {
    /// Load runtime & model configuration from a `sovereign.toml` path.
    pub fn from_toml_file(config_path: &Path, data_dir_override: Option<&Path>) -> Result<Self> {
        let raw_text = std::fs::read_to_string(config_path).map_err(|e| {
            SovereignError::Io(format!(
                "failed reading LLM config '{}': {e}",
                config_path.display()
            ))
        })?;
        let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        Self::from_toml_str(&raw_text, base_dir, data_dir_override)
    }

    /// Parse runtime & model configuration from TOML text anchored at `base_dir`.
    pub fn from_toml_str(
        raw_text: &str,
        base_dir: &Path,
        data_dir_override: Option<&Path>,
    ) -> Result<Self> {
        let parsed: RawTomlConfig = toml::from_str(raw_text)
            .map_err(|e| SovereignError::InvalidInput(format!("invalid LLM TOML config: {e}")))?;

        let data_dir = match data_dir_override {
            Some(p) => p.to_path_buf(),
            None => match parsed
                .server
                .data_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw_dir) => resolve_path(base_dir, raw_dir),
                None => default_app_data_dir(),
            },
        };

        let llama_server_bin = parsed
            .runtime
            .llama_server_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| resolve_path(base_dir, s));

        let to_entry =
            |raw: Option<RawModelEntry>, default_role: ModelRole| -> Option<ModelEntry> {
                let raw = raw?;
                if raw.id.trim().is_empty() || raw.model_path.trim().is_empty() {
                    return None;
                }
                let id = raw.id.trim().to_owned();
                let supports_thinking = raw
                    .supports_thinking
                    .unwrap_or_else(|| infer_supports_thinking(&id));
                Some(ModelEntry {
                    id,
                    role: raw.role.unwrap_or(default_role),
                    model_path: resolve_path(base_dir, raw.model_path.trim()),
                    size_bytes: raw.size_bytes,
                    sha256: clean_opt(raw.sha256),
                    mmproj_path: raw
                        .mmproj_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| resolve_path(base_dir, s)),
                    mmproj_size_bytes: raw.mmproj_size_bytes,
                    mmproj_sha256: clean_opt(raw.mmproj_sha256),
                    supports_thinking,
                })
            };

        let extra = parsed
            .models
            .extra
            .into_iter()
            .filter_map(|raw| {
                if raw.id.trim().is_empty() || raw.model_path.trim().is_empty() {
                    tracing::warn!(
                        id = %raw.id,
                        model_path = %raw.model_path,
                        "skipping malformed [[models.extra]] entry: id and model_path are required"
                    );
                    None
                } else {
                    to_entry(Some(raw), ModelRole::Reasoning)
                }
            })
            .collect();

        let draft_model_path = parsed
            .runtime
            .draft_model_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| resolve_path(base_dir, s));

        let code_context_window = parsed
            .code
            .and_then(|c| c.context_window)
            .unwrap_or(DEFAULT_CODE_CONTEXT_WINDOW)
            .clamp(MIN_CODE_CONTEXT_WINDOW, MAX_CODE_CONTEXT_WINDOW);

        Ok(Self {
            data_dir,
            llama_server_bin,
            llama_server_sha256: clean_opt(parsed.runtime.llama_server_sha256),
            context_size: parsed.runtime.context_size.unwrap_or(8192),
            code_context_window,
            parallel_slots: parsed.runtime.parallel_slots.unwrap_or(1).max(1),
            gpu_layers: parsed.runtime.gpu_layers.unwrap_or(99),
            vlm_image_min_tokens: parsed.runtime.vlm_image_min_tokens.unwrap_or(1024),
            cache_prompt: parsed.runtime.cache_prompt.unwrap_or(true),
            draft_model_path,
            startup_timeout_ms: 60_000,
            registry: ModelRegistry {
                code: to_entry(parsed.models.code, ModelRole::Code),
                reasoning: to_entry(parsed.models.reasoning, ModelRole::Reasoning),
                vision: to_entry(parsed.models.vision, ModelRole::Vision),
                extra,
            },
        })
    }
}

fn default_app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let trimmed = local.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("MAOS-Sovereign");
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let trimmed = profile.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("AppData")
                    .join("Local")
                    .join("MAOS-Sovereign");
            }
        }
        std::env::temp_dir().join("MAOS-Sovereign")
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("maos-sovereign");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("Library")
                    .join("Application Support")
                    .join("maos-sovereign");
            }
        }
        std::env::temp_dir().join("maos-sovereign")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("maos-sovereign");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join(".local")
                    .join("share")
                    .join("maos-sovereign");
            }
        }
        std::env::temp_dir().join("maos-sovereign")
    }
}

fn clean_opt(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedHashRecord {
    pub size_bytes: u64,
    pub mtime_nanos: u128,
    pub sha256: String,
}

/// Persistent SHA-256 verification cache keyed by canonicalized/raw path string.
///
/// Avoids re-hashing multi-gigabyte GGUF weights on every model swap (`A6`).
#[derive(Debug, Clone)]
pub struct ShaCacheStore {
    cache_path: PathBuf,
}

impl ShaCacheStore {
    pub fn new(cache_path: impl Into<PathBuf>) -> Self {
        Self {
            cache_path: cache_path.into(),
        }
    }

    pub fn in_data_dir(data_dir: &Path) -> Self {
        Self::new(data_dir.join("sha256_cache.json"))
    }

    /// Verify a file's optional expected size and SHA-256, caching `(size, mtime) -> sha256`.
    pub fn verify_file(
        &self,
        path: &Path,
        expected_size: Option<u64>,
        expected_sha256: Option<&str>,
    ) -> Result<String> {
        let meta = std::fs::metadata(path).map_err(|e| {
            SovereignError::Unavailable(format!(
                "required asset missing or unreadable at '{}': {e}",
                path.display()
            ))
        })?;
        if !meta.is_file() {
            return Err(SovereignError::Unavailable(format!(
                "asset path '{}' is not a regular file",
                path.display()
            )));
        }

        let size_bytes = meta.len();
        if let Some(exp_size) = expected_size {
            if size_bytes != exp_size {
                return Err(SovereignError::PolicyDenied(format!(
                    "size mismatch for '{}': expected {exp_size} bytes, found {size_bytes} bytes",
                    path.display()
                )));
            }
        }

        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        let key = std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned();

        let mut cache = self.load_map();
        if let Some(rec) = cache.get(&key) {
            if rec.size_bytes == size_bytes && rec.mtime_nanos == mtime_nanos {
                check_expected_sha(path, &rec.sha256, expected_sha256)?;
                return Ok(rec.sha256.clone());
            }
        }

        let computed = compute_file_sha256_chunked(path)?;
        check_expected_sha(path, &computed, expected_sha256)?;

        cache.insert(
            key,
            CachedHashRecord {
                size_bytes,
                mtime_nanos,
                sha256: computed.clone(),
            },
        );
        self.save_map(&cache)?;
        Ok(computed)
    }

    fn load_map(&self) -> HashMap<String, CachedHashRecord> {
        let Ok(raw) = std::fs::read_to_string(&self.cache_path) else {
            return HashMap::new();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn save_map(&self, map: &HashMap<String, CachedHashRecord>) -> Result<()> {
        if let Some(parent) = self.cache_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    SovereignError::Io(format!(
                        "failed creating cache dir '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let body = serde_json::to_string_pretty(map)
            .map_err(|e| SovereignError::Internal(format!("serialize sha cache: {e}")))?;
        let tmp = self.cache_path.with_extension(format!(
            "json.{}.{}.tmp",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&tmp, body).map_err(|e| {
            SovereignError::Io(format!("failed writing sha cache '{}': {e}", tmp.display()))
        })?;
        let mut last_err = None;
        for attempt in 0..4 {
            match std::fs::rename(&tmp, &self.cache_path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 3 => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        let err = last_err.expect("rename failure");
        Err(SovereignError::Io(format!(
            "failed committing sha cache '{}': {err}",
            self.cache_path.display()
        )))
    }
}

fn check_expected_sha(path: &Path, actual: &str, expected: Option<&str>) -> Result<()> {
    if let Some(exp) = expected.map(str::trim).filter(|s| !s.is_empty()) {
        if !actual.eq_ignore_ascii_case(exp) {
            return Err(SovereignError::PolicyDenied(format!(
                "SHA-256 mismatch for '{}': expected {exp}, got {actual}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Streamingly compute lowercase hex SHA-256 in 4 MiB chunks.
pub fn compute_file_sha256_chunked(path: &Path) -> Result<String> {
    let file = File::open(path).map_err(|e| {
        SovereignError::Io(format!(
            "failed opening '{}' for SHA-256 verification: {e}",
            path.display()
        ))
    })?;
    let mut reader = BufReader::with_capacity(4 * 1024 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            SovereignError::Io(format!(
                "failed reading '{}' during SHA-256 verification: {e}",
                path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
