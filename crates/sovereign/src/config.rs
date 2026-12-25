use serde::Deserialize;
use sovereign_types::{Result, SovereignError};
use std::collections::BTreeMap;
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

    pub fn is_loopback_only(&self) -> bool {
        match self.network {
            IpAddr::V4(v4) => self.prefix >= 8 && v4.is_loopback(),
            IpAddr::V6(v6) => self.prefix == 128 && v6.is_loopback(),
        }
    }

    /// Canonical `addr/prefix` text (network is already masked at parse).
    pub fn to_cidr_string(&self) -> String {
        format!("{}/{}", self.network, self.prefix)
    }
}

/// Returns true when `ip` (including IPv4-mapped IPv6 addresses) matches any CIDR in `cidrs`.
pub fn ip_in_cidrs(ip: IpAddr, cidrs: &[IpCidr]) -> bool {
    let normalized = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    cidrs.iter().any(|cidr| cidr.contains(normalized))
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
    pub ring: RingConfig,
    pub vault: VaultConfig,
    pub code: CodeConfig,
    pub voice: VoiceConfig,
    pub dive: DiveConfig,
}

pub const PARADEE_CONFIG_SHA256: &str =
    "021428dbdf35d2cc1d25f66e012ca2fef0439326eb3d60bea79955e223fdd713";
pub const PARADEE_G2P_JSON_GZ_SHA256: &str =
    "021865a4b25641c47f110eec78d8f2bcab30dd8e5ebe6ca363e96624327234a5";
pub const PARADEE_G2P_ONNX_SHA256: &str =
    "121609f7860de960e329b882695b46b208232af0b05f8a00918dbd91bc3c5be8";
pub const PARADEE_INT8_ONNX_SHA256: &str =
    "f68ed87562d040693dd0dd34e99c11b35ca24294e2149b840503bd1f25a2199f";
pub const PARADEE_VOICES: [&str; 8] = [
    "af_heart",
    "bf_isabella",
    "am_puck",
    "bm_fable",
    "hf_alpha",
    "hm_omega",
    "ff_siwis",
    "em_alex",
];

pub fn default_paradee_model_dir() -> PathBuf {
    default_data_dir().join("models").join("paradee-8m-v1.3")
}

#[derive(Debug, Clone)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub engine: String,
    pub model_path: Option<PathBuf>,
    pub model_sha256: Option<String>,
    pub decoder_path: Option<PathBuf>,
    pub decoder_sha256: Option<String>,
    pub tokenizer_path: Option<PathBuf>,
    pub tokenizer_sha256: Option<String>,
    pub sample_rate: u32,
    pub threads: u32,
    pub tts_enabled: bool,
    pub tts_model_dir: Option<PathBuf>,
    pub tts_voice: String,
    pub tts_speed: f32,
    pub tts_threads: u32,
    pub tts_config_sha256: String,
    pub tts_model_sha256: String,
    pub tts_g2p_onnx_sha256: String,
    pub tts_g2p_json_sha256: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: "Ctrl+Shift+S".to_owned(),
            engine: "whisper".to_owned(),
            model_path: None,
            model_sha256: None,
            decoder_path: None,
            decoder_sha256: None,
            tokenizer_path: None,
            tokenizer_sha256: None,
            sample_rate: 16_000,
            threads: 2,
            tts_enabled: false,
            tts_model_dir: None,
            tts_voice: "af_heart".to_owned(),
            tts_speed: 1.0,
            tts_threads: 1,
            tts_config_sha256: PARADEE_CONFIG_SHA256.to_owned(),
            tts_model_sha256: PARADEE_INT8_ONNX_SHA256.to_owned(),
            tts_g2p_onnx_sha256: PARADEE_G2P_ONNX_SHA256.to_owned(),
            tts_g2p_json_sha256: PARADEE_G2P_JSON_GZ_SHA256.to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiveConfig {
    /// Dive is off by default (`[dive].enabled = false`).
    pub enabled: bool,
    /// `"dry_run" | "background" | "drive"` (first-run default `dry_run`).
    pub default_mode: String,
    /// Memory-only lease TTL seconds, clamped to `60..=1800`.
    pub lease_secs: u64,
    /// Per-action confirm card countdown; expiry = deny (default `15`).
    pub confirm_timeout_secs: u64,
    pub max_turns: u32,
    pub max_seconds: u64,
    pub max_tokens: u32,
    pub max_frame_edge: u32,
    pub jpeg_quality: u8,
    /// Case-insensitive executable names refused for Dive control.
    pub protected_apps: Vec<String>,
}

impl Default for DiveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            default_mode: "dry_run".to_owned(),
            lease_secs: sovereign_agent::dive::policy::DEFAULT_LEASE_SECS,
            confirm_timeout_secs: sovereign_agent::dive::policy::DEFAULT_CONFIRM_TIMEOUT_SECS,
            max_turns: 12,
            max_seconds: 180,
            max_tokens: 300,
            max_frame_edge: 1280,
            jpeg_quality: 75,
            protected_apps: sovereign_agent::dive::policy::DEFAULT_PROTECTED_APPS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }
}

impl DiveConfig {
    /// Convert to the policy crate's `DivePolicyConfig` (single source for
    /// lease/confirm/protected defaults lives in `sovereign-agent` policy.rs).
    pub fn to_policy_config(&self) -> sovereign_agent::dive::policy::DivePolicyConfig {
        sovereign_agent::dive::policy::DivePolicyConfig {
            enabled: self.enabled,
            lease_secs: self.lease_secs,
            confirm_timeout: std::time::Duration::from_secs(self.confirm_timeout_secs),
            run_approval_timeout: std::time::Duration::from_secs(
                sovereign_agent::dive::policy::DEFAULT_RUN_APPROVAL_TIMEOUT_SECS,
            ),
            protected_apps: self.protected_apps.clone(),
            excluded_pids: vec![std::process::id()],
            platform: sovereign_safety::dive_gate::DivePlatform::Windows,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CodeConfig {
    pub enabled: bool,
    pub repo_root: Option<PathBuf>,
    pub context_window: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct RingConfig {
    pub enabled: bool,
    pub mode: String,
    pub executor: String,
    pub hotkey: String,
    pub recipes_dir: PathBuf,
    pub max_plan_steps: usize,
    pub max_delegation_depth: usize,
    pub delegation_max_tokens: u32,
    pub approval_timeout_secs: u64,
    pub undo_retention_days: u32,
    pub roots: BTreeMap<String, String>,
    pub mail: RingMailConfig,
}

#[derive(Debug, Clone)]
pub struct RingMailConfig {
    pub enabled: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_tls: String,
    pub smtp_username: String,
    pub from_address: String,
    pub allowed_recipient_domains: Vec<String>,
    pub allowed_host_cidrs: Vec<IpCidr>,
    pub ca_cert_path: Option<PathBuf>,
    pub relay_enabled: bool,
    pub peers: Vec<RingMailPeerConfig>,
    pub local_domains: Vec<String>,
    pub max_recipients: usize,
    pub max_attachments: usize,
    pub max_attachment_mb: usize,
    pub send_delay_secs: u64,
    pub reader: String,
    pub mailpit_api: String,
    pub demo_server: Option<RingMailDemoServerConfig>,
}

impl RingMailConfig {
    /// Distinct ports used by configured SMTP and enabled relay peers.
    pub fn mail_target_ports(&self) -> Vec<u16> {
        let mut ports = std::collections::BTreeSet::new();
        if self.smtp_port != 0 {
            ports.insert(self.smtp_port);
        }
        if self.relay_enabled {
            for peer in &self.peers {
                if peer.enabled {
                    if let Some((_, _, port)) = extract_url_scheme_host_port(&peer.base_url) {
                        if port != 0 {
                            ports.insert(port);
                        }
                    }
                }
            }
        }
        ports.into_iter().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingMailPeerConfig {
    pub peer_id: String,
    pub name: String,
    pub base_url: String,
    pub cidr: IpCidr,
    pub ca_cert_path: Option<PathBuf>,
    pub tls_fingerprint: Option<String>,
    pub domain: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct RingMailDemoServerConfig {
    pub bin: PathBuf,
    pub sha256: String,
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
    #[serde(default)]
    ring: RawRing,
    #[serde(default)]
    vault: RawVault,
    #[serde(default)]
    code: RawCode,
    #[serde(default)]
    voice: RawVoice,
    #[serde(default)]
    tts: RawTts,
    #[serde(default)]
    dive: RawDive,
}

#[derive(Debug, Default, Deserialize)]
struct RawDive {
    enabled: Option<bool>,
    default_mode: Option<String>,
    lease_secs: Option<u64>,
    confirm_timeout_secs: Option<u64>,
    max_turns: Option<u32>,
    max_seconds: Option<u64>,
    max_tokens: Option<u32>,
    max_frame_edge: Option<u32>,
    jpeg_quality: Option<u32>,
    protected_apps: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct RawVoice {
    enabled: Option<bool>,
    hotkey: Option<String>,
    engine: Option<String>,
    model_path: Option<String>,
    model_sha256: Option<String>,
    decoder_path: Option<String>,
    decoder_sha256: Option<String>,
    tokenizer_path: Option<String>,
    tokenizer_sha256: Option<String>,
    sample_rate: Option<u32>,
    threads: Option<u32>,
    tts_enabled: Option<bool>,
    tts_model_dir: Option<String>,
    tts_voice: Option<String>,
    tts_speed: Option<f32>,
    tts_threads: Option<u32>,
    tts_config_sha256: Option<String>,
    tts_model_sha256: Option<String>,
    tts_g2p_onnx_sha256: Option<String>,
    tts_g2p_json_sha256: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawTts {
    enabled: Option<bool>,
    model_dir: Option<String>,
    voice: Option<String>,
    speed: Option<f32>,
    threads: Option<u32>,
    config_sha256: Option<String>,
    model_sha256: Option<String>,
    g2p_onnx_sha256: Option<String>,
    g2p_json_sha256: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawCode {
    enabled: Option<bool>,
    repo_root: Option<String>,
    context_window: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRing {
    enabled: Option<bool>,
    mode: Option<String>,
    executor: Option<String>,
    hotkey: Option<String>,
    recipes_dir: Option<String>,
    max_plan_steps: Option<usize>,
    max_delegation_depth: Option<usize>,
    delegation_max_tokens: Option<u32>,
    approval_timeout_secs: Option<u64>,
    undo_retention_days: Option<u32>,
    #[serde(default)]
    roots: BTreeMap<String, String>,
    #[serde(default)]
    mail: RawRingMail,
}

#[derive(Debug, Default, Deserialize)]
struct RawRingMail {
    enabled: Option<bool>,
    smtp_host: Option<String>,
    smtp_port: Option<u16>,
    smtp_tls: Option<String>,
    smtp_username: Option<String>,
    from_address: Option<String>,
    allowed_recipient_domains: Option<Vec<String>>,
    allowed_host_cidrs: Option<Vec<String>>,
    ca_cert_path: Option<String>,
    relay_enabled: Option<bool>,
    #[serde(default)]
    peers: Vec<RawRingMailPeer>,
    local_domains: Option<Vec<String>>,
    max_recipients: Option<usize>,
    max_attachments: Option<usize>,
    max_attachment_mb: Option<usize>,
    send_delay_secs: Option<u64>,
    reader: Option<String>,
    mailpit_api: Option<String>,
    #[serde(default)]
    demo_server: RawRingMailDemoServer,
}

#[derive(Debug, Default, Deserialize)]
struct RawRingMailPeer {
    peer_id: Option<String>,
    name: Option<String>,
    base_url: Option<String>,
    cidr: Option<String>,
    ca_cert_path: Option<String>,
    tls_fingerprint: Option<String>,
    domain: Option<String>,
    enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct RawRingMailDemoServer {
    bin: Option<String>,
    sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VaultConfig {
    pub enabled: bool,
    pub raw_db: PathBuf,
    pub notes_dir: PathBuf,
    pub domain_file: PathBuf,
    pub digest_time: String,
    pub drop_folder: Option<PathBuf>,
    pub watched_folders: Vec<WatchedFolder>,
    pub poll_interval_secs: u64,
    pub retention_days: i64,
    pub label_packs: Vec<String>,
    pub external_export_scopes: Vec<String>,
    pub export_root: PathBuf,
    pub label_packs_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct WatchedFolder {
    pub path: PathBuf,
    pub scope: String,
    pub labels: Vec<String>,
    pub clearance: String,
    pub retention_days: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct RawVault {
    enabled: Option<bool>,
    raw_db: Option<String>,
    notes_dir: Option<String>,
    domain_file: Option<String>,
    digest_time: Option<String>,
    drop_folder: Option<String>,
    #[serde(default)]
    watched_folders: Vec<RawWatchedFolder>,
    poll_interval_secs: Option<u64>,
    retention_days: Option<i64>,
    label_packs: Option<Vec<String>>,
    external_export_scopes: Option<Vec<String>>,
    export_root: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawWatchedFolder {
    path: Option<String>,
    scope: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    clearance: Option<String>,
    retention_days: Option<i64>,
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

/// Parse `[voice]` and optional `[tts]` sections (`docs/dive/CONTRACTS.md` §5, SPEC §4.5).
fn parse_voice_config(raw: &RawVoice, raw_tts: &RawTts, base_dir: &Path) -> Result<VoiceConfig> {
    let enabled = raw.enabled.unwrap_or(false);
    let hotkey = raw
        .hotkey
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Ctrl+Shift+S")
        .to_owned();
    let engine = raw
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("whisper")
        .to_ascii_lowercase();
    if engine != "whisper" && engine != "earlybird" {
        return Err(SovereignError::InvalidInput(format!(
            "invalid [voice].engine '{engine}': expected 'whisper' or 'earlybird'"
        )));
    }
    let sample_rate = raw.sample_rate.unwrap_or(16_000);
    if sample_rate == 0 {
        return Err(SovereignError::InvalidInput(
            "invalid [voice].sample_rate 0: must be > 0".to_owned(),
        ));
    }
    let threads = raw.threads.unwrap_or(2).clamp(1, 32);
    let model_path = resolve_optional(base_dir, raw.model_path.as_deref());
    let model_sha256 = clean_opt(raw.model_sha256.clone()).map(|s| s.to_ascii_lowercase());
    let decoder_path = resolve_optional(base_dir, raw.decoder_path.as_deref());
    let decoder_sha256 = clean_opt(raw.decoder_sha256.clone()).map(|s| s.to_ascii_lowercase());
    let tokenizer_path = resolve_optional(base_dir, raw.tokenizer_path.as_deref());
    let tokenizer_sha256 = clean_opt(raw.tokenizer_sha256.clone()).map(|s| s.to_ascii_lowercase());

    if enabled {
        let Some(ref path) = model_path else {
            return Err(SovereignError::PolicyDenied(
                "[voice] enabled=true requires [voice].model_path".to_owned(),
            ));
        };
        let expected = model_sha256.as_deref().unwrap_or("");
        if expected.is_empty() {
            return Err(SovereignError::PolicyDenied(
                "[voice] enabled=true requires [voice].model_sha256".to_owned(),
            ));
        }
        if path.is_file() {
            let actual = sovereign_llm::compute_file_sha256_chunked(path).map_err(|_| {
                SovereignError::PolicyDenied("voice.model_path sha256 mismatch".to_owned())
            })?;
            if actual != expected {
                return Err(SovereignError::PolicyDenied(format!(
                    "voice.model_path sha256 mismatch: expected {expected}, got {actual}"
                )));
            }
        }
        // Directory form: verify encoder_model.onnx inside it (or onnx/encoder_model.onnx).
        else if path.is_dir() {
            let enc = if path.join("onnx").join("encoder_model.onnx").is_file() {
                path.join("onnx").join("encoder_model.onnx")
            } else {
                path.join("encoder_model.onnx")
            };
            let actual = sovereign_llm::compute_file_sha256_chunked(&enc).map_err(|_| {
                SovereignError::PolicyDenied("voice.model_path encoder sha256 mismatch".to_owned())
            })?;
            if actual != expected {
                return Err(SovereignError::PolicyDenied(format!(
                    "voice.model_path sha256 mismatch: expected {expected}, got {actual}"
                )));
            }
        } else {
            return Err(SovereignError::Unavailable(format!(
                "[voice].model_path not found: {}",
                path.display()
            )));
        }
    }

    let tts_enabled = raw_tts.enabled.or(raw.tts_enabled).unwrap_or(false);
    let tts_voice = raw_tts
        .voice
        .as_deref()
        .or(raw.tts_voice.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("af_heart")
        .to_ascii_lowercase();
    if !PARADEE_VOICES.contains(&tts_voice.as_str()) {
        return Err(SovereignError::InvalidInput(format!(
            "invalid tts_voice '{tts_voice}': expected one of {}",
            PARADEE_VOICES.join(", ")
        )));
    }
    let raw_speed = raw_tts.speed.or(raw.tts_speed).unwrap_or(1.0);
    if !raw_speed.is_finite() {
        return Err(SovereignError::InvalidInput(format!(
            "invalid tts_speed {raw_speed}: must be finite"
        )));
    }
    let tts_speed = raw_speed.clamp(0.5, 2.0);
    let tts_threads = raw_tts.threads.or(raw.tts_threads).unwrap_or(1).clamp(1, 8);
    let tts_config_sha256 = clean_opt(raw_tts.config_sha256.clone())
        .or_else(|| clean_opt(raw.tts_config_sha256.clone()))
        .unwrap_or_else(|| PARADEE_CONFIG_SHA256.to_owned());
    let tts_model_sha256 = clean_opt(raw_tts.model_sha256.clone())
        .or_else(|| clean_opt(raw.tts_model_sha256.clone()))
        .unwrap_or_else(|| PARADEE_INT8_ONNX_SHA256.to_owned());
    let tts_g2p_onnx_sha256 = clean_opt(raw_tts.g2p_onnx_sha256.clone())
        .or_else(|| clean_opt(raw.tts_g2p_onnx_sha256.clone()))
        .unwrap_or_else(|| PARADEE_G2P_ONNX_SHA256.to_owned());
    let tts_g2p_json_sha256 = clean_opt(raw_tts.g2p_json_sha256.clone())
        .or_else(|| clean_opt(raw.tts_g2p_json_sha256.clone()))
        .unwrap_or_else(|| PARADEE_G2P_JSON_GZ_SHA256.to_owned());

    let explicit_tts_dir = resolve_optional(
        base_dir,
        raw_tts
            .model_dir
            .as_deref()
            .or(raw.tts_model_dir.as_deref()),
    );
    let tts_model_dir = if tts_enabled {
        let resolved = explicit_tts_dir.unwrap_or_else(default_paradee_model_dir);
        crate::tts::verify_paradee_bundle_files(
            &resolved,
            &tts_config_sha256,
            &tts_model_sha256,
            &tts_g2p_onnx_sha256,
            &tts_g2p_json_sha256,
        )?;
        Some(resolved)
    } else {
        explicit_tts_dir
    };

    Ok(VoiceConfig {
        enabled,
        hotkey,
        engine,
        model_path,
        model_sha256,
        decoder_path,
        decoder_sha256,
        tokenizer_path,
        tokenizer_sha256,
        sample_rate,
        threads,
        tts_enabled,
        tts_model_dir,
        tts_voice,
        tts_speed,
        tts_threads,
        tts_config_sha256,
        tts_model_sha256,
        tts_g2p_onnx_sha256,
        tts_g2p_json_sha256,
    })
}

/// Parse the `[dive]` section (`docs/dive/CONTRACTS.md` §5).
fn parse_dive_config(raw: &RawDive) -> Result<DiveConfig> {
    let d = DiveConfig::default();
    let enabled = raw.enabled.unwrap_or(d.enabled);
    let default_mode = raw
        .default_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&d.default_mode)
        .to_ascii_lowercase();
    if !matches!(default_mode.as_str(), "dry_run" | "background" | "drive") {
        return Err(SovereignError::InvalidInput(format!(
            "invalid [dive].default_mode '{default_mode}': expected 'dry_run', 'background' or 'drive'"
        )));
    }
    let lease_secs = raw
        .lease_secs
        .unwrap_or(d.lease_secs)
        .clamp(
            sovereign_agent::dive::policy::MIN_LEASE_SECS,
            sovereign_agent::dive::policy::MAX_LEASE_SECS,
        );
    let confirm_timeout_secs = raw.confirm_timeout_secs.unwrap_or(d.confirm_timeout_secs);
    let max_turns = raw.max_turns.unwrap_or(d.max_turns);
    let max_seconds = raw.max_seconds.unwrap_or(d.max_seconds);
    let max_tokens = raw.max_tokens.unwrap_or(d.max_tokens);
    let max_frame_edge = raw.max_frame_edge.unwrap_or(d.max_frame_edge);
    let jpeg_quality = raw
        .jpeg_quality
        .unwrap_or(u32::from(d.jpeg_quality))
        .clamp(1, 100) as u8;
    let protected_apps = match &raw.protected_apps {
        Some(list) if !list.is_empty() => list
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => d.protected_apps.clone(),
    };
    Ok(DiveConfig {
        enabled,
        default_mode,
        lease_secs,
        confirm_timeout_secs,
        max_turns,
        max_seconds,
        max_tokens,
        max_frame_edge,
        jpeg_quality,
        protected_apps,
    })
}

/// Parse the `[vault]` section (CONTRACTS 6); relative paths resolve under `data_dir`.
fn parse_vault_config(raw: &RawVault, data_dir: &Path) -> Result<VaultConfig> {
    fn resolve_under(data_dir: &Path, raw_value: Option<&str>, default_rel: &str) -> PathBuf {
        let rel = raw_value
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_rel);
        let candidate = Path::new(rel);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            data_dir.join(candidate)
        }
    }
    let digest_time = raw
        .digest_time
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("23:30")
        .to_owned();
    let (hour, minute) = digest_time.split_once(':').unwrap_or(("", ""));
    let digest_ok = hour.len() == 2
        && minute.len() == 2
        && hour.parse::<u32>().is_ok_and(|h| h < 24)
        && minute.parse::<u32>().is_ok_and(|m| m < 60);
    if !digest_ok {
        return Err(SovereignError::InvalidInput(format!(
            "invalid [vault].digest_time '{digest_time}': want local HH:MM"
        )));
    }
    let mut watched_folders = Vec::new();
    for folder in &raw.watched_folders {
        let path_raw = folder.path.as_deref().map(str::trim).unwrap_or("");
        if path_raw.is_empty() {
            return Err(SovereignError::InvalidInput(
                "invalid [vault] watched folder: path must not be empty".to_owned(),
            ));
        }
        let scope = folder.scope.as_deref().map(str::trim).unwrap_or("");
        if scope.is_empty() {
            return Err(SovereignError::InvalidInput(
                "invalid [vault] watched folder: scope must not be empty".to_owned(),
            ));
        }
        let clearance = folder
            .clearance
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("internal");
        if sovereign_kb::vault::ClearanceLevel::parse(clearance).is_none() {
            return Err(SovereignError::InvalidInput(format!(
                "invalid [vault] watched folder clearance '{clearance}'"
            )));
        }
        let candidate = Path::new(path_raw);
        watched_folders.push(WatchedFolder {
            path: if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                data_dir.join(candidate)
            },
            scope: scope.to_owned(),
            labels: folder.labels.clone(),
            clearance: clearance.to_owned(),
            retention_days: folder.retention_days,
        });
    }
    Ok(VaultConfig {
        enabled: raw.enabled.unwrap_or(false),
        raw_db: resolve_under(data_dir, raw.raw_db.as_deref(), "vault/raw.sqlite"),
        notes_dir: resolve_under(data_dir, raw.notes_dir.as_deref(), "vault/notes"),
        domain_file: resolve_under(data_dir, raw.domain_file.as_deref(), "vault/domain.toml"),
        digest_time,
        drop_folder: raw
            .drop_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let candidate = Path::new(s);
                if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    data_dir.join(candidate)
                }
            }),
        watched_folders,
        poll_interval_secs: raw.poll_interval_secs.unwrap_or(30),
        retention_days: raw.retention_days.unwrap_or(90),
        label_packs: raw.label_packs.clone().unwrap_or_else(|| vec!["pii".to_owned()]),
        external_export_scopes: raw.external_export_scopes.clone().unwrap_or_default(),
        export_root: resolve_under(data_dir, raw.export_root.as_deref(), "vault/exports"),
        label_packs_dir: data_dir.join("vault/label_packs"),
    })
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
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let cfg_candidate = select_config_path(
            cli_config,
            env_cfg.as_deref(),
            None,
            platform_config_path().as_deref(),
            exe_dir.as_deref(),
            &cwd,
        );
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

        let config_path = select_config_path(
            cli_config,
            env_config,
            env_data_dir,
            platform_config_path().as_deref(),
            exe_dir,
            &cwd,
        );
        let raw = if let Some(path) = config_path.as_deref() {
            let text = std::fs::read_to_string(path).map_err(|e| {
                SovereignError::Io(format!("failed to read config '{}': {e}", path.display()))
            })?;
            toml::from_str(&text).map_err(|e| {
                SovereignError::InvalidInput(format!(
                    "invalid TOML in config '{}': {e}",
                    path.display()
                ))
            })?
        } else {
            RawConfig::default()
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
        if !is_loopback_host_name(&bind_host) {
            return Err(SovereignError::PolicyDenied(
                "configuration rejected: bind_host must be localhost or a loopback IP (use --lan for explicit LAN access)".to_owned(),
            ));
        }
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
            .map(|raw_cidr| {
                let parsed = IpCidr::parse(raw_cidr)?;
                if parsed.prefix == 0 {
                    return Err(SovereignError::InvalidInput(format!(
                        "refusing wildcard CIDR '{raw_cidr}' in [server].lan_allowed_cidrs"
                    )));
                }
                Ok(parsed)
            })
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

        let ring = parse_and_validate_ring(&raw.ring, &base_dir, exe_dir, &data_dir)?;
        let vault = parse_vault_config(&raw.vault, &data_dir)?;
        let code = CodeConfig {
            enabled: raw.code.enabled.unwrap_or(false),
            repo_root: resolve_optional(&base_dir, raw.code.repo_root.as_deref()),
            context_window: raw.code.context_window,
        };
        let voice = parse_voice_config(&raw.voice, &raw.tts, &base_dir)?;
        let dive = parse_dive_config(&raw.dive)?;
        let mut protected_paths = vec![
            data_dir.clone(),
            web_gui_dist.clone(),
            bots_dir.clone(),
            ring.recipes_dir.clone(),
            templates_dir.clone(),
        ];
        protected_paths.extend(config_path.iter().cloned());
        protected_paths.extend(exe_dir.map(Path::to_path_buf));
        for anchor in [
            cwd.as_path(),
            config_path
                .as_deref()
                .and_then(Path::parent)
                .unwrap_or(&cwd),
            exe_dir.unwrap_or(&cwd),
        ] {
            if let Some(git_dir) = find_git_metadata(anchor) {
                if !protected_paths.contains(&git_dir) {
                    protected_paths.push(git_dir);
                }
            }
        }
        if let Some(path) = protected_paths
            .iter()
            .find(|path| sovereign_agent::paths_overlap(&workspace_root, path))
        {
            return Err(SovereignError::PolicyDenied(format!(
                "configuration rejected: workspace_root '{}' overlaps protected path '{}'",
                workspace_root.display(),
                path.display()
            )));
        }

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
            ring,
            vault,
            code,
            voice,
            dive,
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

fn config_search_paths(
    cli_config: Option<&Path>,
    env_config: Option<&Path>,
    env_data_dir: Option<&str>,
    user_config: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: &Path,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    paths.extend(
        [cli_config, env_config]
            .into_iter()
            .flatten()
            .map(|path| make_absolute(cwd, path)),
    );
    if let Some(dir) = env_data_dir.map(str::trim).filter(|s| !s.is_empty()) {
        paths.push(make_absolute(cwd, Path::new(dir)).join("sovereign.toml"));
    }
    if let Some(path) = user_config {
        paths.push(make_absolute(cwd, path));
    }
    if let Some(dir) = exe_dir {
        paths.push(make_absolute(dir, Path::new("sovereign.toml")));
    }
    paths.push(cwd.join("sovereign.toml"));
    paths
}

fn select_config_path(
    cli_config: Option<&Path>,
    env_config: Option<&Path>,
    env_data_dir: Option<&str>,
    user_config: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: &Path,
) -> Option<PathBuf> {
    let explicit = cli_config.is_some() || env_config.is_some();
    let paths = config_search_paths(
        cli_config,
        env_config,
        env_data_dir,
        user_config,
        exe_dir,
        cwd,
    );
    if explicit {
        paths.into_iter().next()
    } else {
        paths.into_iter().find(|path| path.is_file())
    }
}

fn platform_config_path() -> Option<PathBuf> {
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
            })?;
        Some(base.join("MAOS-Sovereign").join("sovereign.toml"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })
            .map(|base| base.join("maos-sovereign").join("sovereign.toml"))
    }
}

pub(crate) fn find_git_metadata(anchor: &Path) -> Option<PathBuf> {
    let mut dir = anchor;
    loop {
        let git = dir.join(".git");
        if git.exists() {
            return Some(git);
        }
        dir = dir.parent()?;
    }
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

fn parse_and_validate_ring(
    raw: &RawRing,
    base_dir: &Path,
    exe_dir: Option<&Path>,
    data_dir: &Path,
) -> Result<RingConfig> {
    let enabled = raw.enabled.unwrap_or(false);
    let mode = non_empty_or(raw.mode.clone(), "workstation");
    if mode == "organisation" {
        return Err(SovereignError::InvalidInput(
            "ring.mode \"organisation\" is not implemented yet (post-SIH); use \"workstation\""
                .to_owned(),
        ));
    }
    if mode != "workstation" {
        return Err(SovereignError::InvalidInput(format!(
            "invalid ring.mode '{mode}'; expected \"workstation\""
        )));
    }

    let executor = raw
        .executor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "loop".to_owned());
    if executor != "loop" && executor != "planner" {
        return Err(SovereignError::InvalidInput(format!(
            "invalid ring.executor '{executor}'; expected \"loop\" or \"planner\""
        )));
    }

    let hotkey = non_empty_or(raw.hotkey.clone(), "Ctrl+Shift+Space");
    let recipes_dir = resolve_resource_dir(
        base_dir,
        raw.recipes_dir.as_deref(),
        "./recipes",
        exe_dir,
        "recipes",
    );

    let mut max_plan_steps = raw.max_plan_steps.unwrap_or(8);
    if max_plan_steps > 12 {
        tracing::warn!(
            configured = max_plan_steps,
            clamped = 12,
            "ring.max_plan_steps exceeds hard cap 12; clamping"
        );
        max_plan_steps = 12;
    }
    max_plan_steps = max_plan_steps.max(1);

    let mut max_delegation_depth = raw.max_delegation_depth.unwrap_or(2);
    if max_delegation_depth > 2 {
        tracing::warn!(
            configured = max_delegation_depth,
            clamped = 2,
            "ring.max_delegation_depth exceeds hard cap 2; clamping"
        );
        max_delegation_depth = 2;
    }

    let delegation_max_tokens = raw.delegation_max_tokens.unwrap_or(3000);
    let approval_timeout_secs = raw.approval_timeout_secs.unwrap_or(300);
    let undo_retention_days = raw.undo_retention_days.unwrap_or(14);

    let mut roots = BTreeMap::new();
    roots.insert("desktop".to_owned(), "auto".to_owned());
    roots.insert("downloads".to_owned(), "auto".to_owned());
    roots.insert("documents".to_owned(), "auto".to_owned());
    for (k, v) in &raw.roots {
        let trimmed = v.trim();
        let resolved = if trimmed == "auto" {
            "auto".to_owned()
        } else {
            make_absolute(base_dir, Path::new(trimmed))
                .to_string_lossy()
                .into_owned()
        };
        roots.insert(k.clone(), resolved);
    }
    for (name, val) in &roots {
        let trimmed = val.trim();
        if trimmed != "auto" {
            let p = Path::new(trimmed);
            if sovereign_agent::paths_overlap(p, data_dir) {
                return Err(SovereignError::PolicyDenied(format!(
                    "ring root '{name}' overlaps a protected directory"
                )));
            }
        }
    }

    let mail = parse_and_validate_ring_mail(&raw.mail, base_dir)?;

    Ok(RingConfig {
        enabled,
        mode,
        executor,
        hotkey,
        recipes_dir,
        max_plan_steps,
        max_delegation_depth,
        delegation_max_tokens,
        approval_timeout_secs,
        undo_retention_days,
        roots,
        mail,
    })
}

fn default_mail_host_cidrs() -> Result<Vec<IpCidr>> {
    Ok(vec![
        IpCidr::parse("127.0.0.0/8")?,
        IpCidr::parse("::1/128")?,
    ])
}

fn is_rfc1918_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn is_rfc4193_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn validate_single_mail_cidr(raw: &str) -> Result<IpCidr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SovereignError::InvalidInput(
            "ring.mail.allowed_host_cidrs entries must not be empty".to_owned(),
        ));
    }
    let addr_part = trimmed
        .split_once('/')
        .map_or(trimmed, |(a, _)| a.trim())
        .trim_start_matches('[')
        .trim_end_matches(']');
    if let Ok(IpAddr::V6(v6)) = addr_part.parse::<IpAddr>() {
        if v6.to_ipv4_mapped().is_some() {
            return Err(SovereignError::PolicyDenied(format!(
                "IPv4-mapped IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
            )));
        }
    }

    let cidr = IpCidr::parse(trimmed)?;
    if cidr.prefix == 0 {
        return Err(SovereignError::PolicyDenied(format!(
            "wildcard CIDR '{trimmed}' is not allowed in ring.mail"
        )));
    }

    match cidr.network {
        IpAddr::V4(v4) => {
            let first = u32::from(v4);
            let mask = !0u32 << (32 - u32::from(cidr.prefix));
            let last = first | !mask;
            let first_ip = Ipv4Addr::from(first);
            let last_ip = Ipv4Addr::from(last);

            if cidr.prefix >= 8 && first_ip.is_loopback() && last_ip.is_loopback() {
                return Ok(cidr);
            }
            if first_ip.octets()[0] == 0 {
                return Err(SovereignError::PolicyDenied(format!(
                    "unspecified CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if first_ip.is_link_local() || last_ip.is_link_local() {
                return Err(SovereignError::PolicyDenied(format!(
                    "link-local CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if first_ip.is_multicast() || last_ip.is_multicast() {
                return Err(SovereignError::PolicyDenied(format!(
                    "multicast CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if cidr.prefix < 16 {
                return Err(SovereignError::PolicyDenied(format!(
                    "IPv4 CIDR '{trimmed}' prefix /{} is shorter than /16 minimum in ring.mail",
                    cidr.prefix
                )));
            }
            if !(is_rfc1918_v4(first_ip) && is_rfc1918_v4(last_ip)) {
                return Err(SovereignError::PolicyDenied(format!(
                    "non-private IPv4 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            Ok(cidr)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if v6.to_ipv4_mapped().is_some()
                || (seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0xffff)
            {
                return Err(SovereignError::PolicyDenied(format!(
                    "IPv4-mapped IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            let first = u128::from(v6);
            let mask = !0u128 << (128 - u32::from(cidr.prefix));
            let last = first | !mask;
            let first_ip = Ipv6Addr::from(first);
            let last_ip = Ipv6Addr::from(last);

            if cidr.prefix == 128 && first_ip.is_loopback() {
                return Ok(cidr);
            }
            if first_ip.is_unspecified() {
                return Err(SovereignError::PolicyDenied(format!(
                    "unspecified IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if first_ip.is_multicast() || last_ip.is_multicast() {
                return Err(SovereignError::PolicyDenied(format!(
                    "multicast IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if is_ipv6_link_local(first_ip) || is_ipv6_link_local(last_ip) {
                return Err(SovereignError::PolicyDenied(format!(
                    "link-local IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            if cidr.prefix < 48 {
                return Err(SovereignError::PolicyDenied(format!(
                    "IPv6 CIDR '{trimmed}' prefix /{} is shorter than /48 minimum in ring.mail",
                    cidr.prefix
                )));
            }
            if !(is_rfc4193_ula(first_ip) && is_rfc4193_ula(last_ip)) {
                return Err(SovereignError::PolicyDenied(format!(
                    "non-ULA IPv6 CIDR '{trimmed}' is not allowed in ring.mail"
                )));
            }
            Ok(cidr)
        }
    }
}

/// Atomically parses and validates `[ring.mail].allowed_host_cidrs`.
/// Any invalid, wildcard, public, link-local, multicast, unspecified, or IPv4-mapped CIDR fails the entire list.
pub fn validate_mail_host_cidrs(raw_cidrs: &[String]) -> Result<Vec<IpCidr>> {
    if raw_cidrs.is_empty() {
        return Err(SovereignError::InvalidInput(
            "ring.mail.allowed_host_cidrs must not be empty".to_owned(),
        ));
    }
    let mut parsed = Vec::with_capacity(raw_cidrs.len());
    for raw in raw_cidrs {
        parsed.push(validate_single_mail_cidr(raw)?);
    }
    Ok(parsed)
}

fn parse_and_validate_mail_peer(
    raw: &RawRingMailPeer,
    base_dir: &Path,
) -> Result<RingMailPeerConfig> {
    let enabled = raw.enabled.unwrap_or(true);
    let peer_id = clean_opt(raw.peer_id.clone()).unwrap_or_default();
    let name = clean_opt(raw.name.clone()).unwrap_or_else(|| peer_id.clone());
    let base_url = clean_opt(raw.base_url.clone()).unwrap_or_default();
    let domain = clean_opt(raw.domain.clone())
        .map(|d| d.to_ascii_lowercase())
        .unwrap_or_default();
    let ca_cert_path = resolve_optional(base_dir, raw.ca_cert_path.as_deref());
    let tls_fingerprint = clean_opt(raw.tls_fingerprint.clone());

    if enabled {
        if peer_id.is_empty() {
            return Err(SovereignError::InvalidInput(
                "ring.mail.peers entry must specify a non-empty peer_id".to_owned(),
            ));
        }
        if domain.is_empty() || domain.contains('@') || domain.chars().any(char::is_whitespace) {
            return Err(SovereignError::InvalidInput(format!(
                "ring.mail.peers '{peer_id}' has invalid domain '{domain}'"
            )));
        }
        let raw_cidr = clean_opt(raw.cidr.clone()).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "ring.mail.peers '{peer_id}' must specify cidr"
            ))
        })?;
        let cidr = validate_single_mail_cidr(&raw_cidr)?;
        let (scheme, host, port) = extract_url_scheme_host_port(&base_url).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "ring.mail.peers '{peer_id}' has invalid base_url '{base_url}'"
            ))
        })?;
        if port == 0 {
            return Err(SovereignError::InvalidInput(format!(
                "ring.mail.peers '{peer_id}' base_url port must be non-zero"
            )));
        }
        if scheme == "http" && !is_loopback_host_name(&host) {
            return Err(SovereignError::PolicyDenied(format!(
                "ring.mail.peers '{peer_id}' must use https:// for non-loopback base_url '{base_url}'"
            )));
        }
        if let Ok(ip) = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            if let IpAddr::V6(v6) = ip {
                if v6.to_ipv4_mapped().is_some() {
                    return Err(SovereignError::PolicyDenied(format!(
                        "ring.mail.peers '{peer_id}' rejects IPv4-mapped IPv6 host"
                    )));
                }
            }
            if !cidr.contains(ip) {
                return Err(SovereignError::PolicyDenied(format!(
                    "ring.mail.peers '{peer_id}' base_url IP '{ip}' is outside its cidr"
                )));
            }
        }
        Ok(RingMailPeerConfig {
            peer_id,
            name,
            base_url,
            cidr,
            ca_cert_path,
            tls_fingerprint,
            domain,
            enabled,
        })
    } else {
        let cidr = match clean_opt(raw.cidr.clone()) {
            Some(c) => validate_single_mail_cidr(&c)?,
            None => IpCidr::parse("127.0.0.1/32")?,
        };
        Ok(RingMailPeerConfig {
            peer_id,
            name,
            base_url,
            cidr,
            ca_cert_path,
            tls_fingerprint,
            domain,
            enabled,
        })
    }
}

fn parse_and_validate_ring_mail(raw: &RawRingMail, base_dir: &Path) -> Result<RingMailConfig> {
    let enabled = raw.enabled.unwrap_or(false);
    let smtp_host = non_empty_or(raw.smtp_host.clone(), "127.0.0.1");
    let smtp_port = raw.smtp_port.unwrap_or(1025);
    let smtp_tls = non_empty_or(raw.smtp_tls.clone(), "none");
    if !matches!(smtp_tls.as_str(), "none" | "starttls" | "tls") {
        return Err(SovereignError::InvalidInput(format!(
            "invalid ring.mail.smtp_tls '{smtp_tls}'"
        )));
    }

    let allowed_host_cidrs = match raw.allowed_host_cidrs {
        Some(ref raw_list) => validate_mail_host_cidrs(raw_list)?,
        None => default_mail_host_cidrs()?,
    };
    let ca_cert_path = resolve_optional(base_dir, raw.ca_cert_path.as_deref());
    let relay_enabled = raw.relay_enabled.unwrap_or(false);

    let mut peers = Vec::with_capacity(raw.peers.len());
    let mut seen_peer_ids = std::collections::HashSet::new();
    for raw_peer in &raw.peers {
        let peer = parse_and_validate_mail_peer(raw_peer, base_dir)?;
        if peer.enabled && !seen_peer_ids.insert(peer.peer_id.clone()) {
            return Err(SovereignError::InvalidInput(format!(
                "duplicate peer_id '{}' in ring.mail.peers",
                peer.peer_id
            )));
        }
        peers.push(peer);
    }

    let has_non_loopback_peer = relay_enabled
        && peers.iter().any(|p| {
            p.enabled
                && (!p.cidr.is_loopback_only()
                    || extract_url_host(&p.base_url)
                        .is_some_and(|h| !is_loopback_host_name(&h)))
        });

    if smtp_tls == "none" && (!is_loopback_host_name(&smtp_host) || has_non_loopback_peer) {
        return Err(SovereignError::PolicyDenied(
            "ring.mail.smtp_tls \"none\" is only allowed when smtp_host and enabled peers are loopback; use \"starttls\" or \"tls\""
                .to_owned(),
        ));
    }

    let smtp_host_clean = smtp_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if !is_loopback_host_name(&smtp_host) {
        if let Ok(ip) = smtp_host_clean.parse::<IpAddr>() {
            if let IpAddr::V6(v6) = ip {
                if v6.to_ipv4_mapped().is_some() {
                    return Err(SovereignError::PolicyDenied(format!(
                        "ring.mail host '{smtp_host}' cannot use IPv4-mapped IPv6"
                    )));
                }
            }
            if !ip_in_cidrs(ip, &allowed_host_cidrs) {
                return Err(SovereignError::PolicyDenied(format!(
                    "ring.mail host '{smtp_host}' must be a loopback host or inside ring.mail.allowed_host_cidrs"
                )));
            }
        } else if !allowed_host_cidrs.iter().any(|c| !c.is_loopback_only()) {
            return Err(SovereignError::PolicyDenied(format!(
                "ring.mail host '{smtp_host}' must be a loopback host unless a private CIDR is set in ring.mail.allowed_host_cidrs"
            )));
        }
    }

    let smtp_username = raw.smtp_username.clone().unwrap_or_default();
    let from_address = non_empty_or(raw.from_address.clone(), "ring@maos.local");
    let allowed_recipient_domains: Vec<String> = raw
        .allowed_recipient_domains
        .clone()
        .unwrap_or_else(|| vec!["maos.local".to_owned()])
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let local_domains: Vec<String> = match raw.local_domains {
        Some(ref list) => list
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        None => {
            if allowed_recipient_domains.is_empty() {
                vec!["maos.local".to_owned()]
            } else {
                allowed_recipient_domains.clone()
            }
        }
    };

    let reader = non_empty_or(raw.reader.clone(), "local");
    if reader == "imap" {
        return Err(SovereignError::InvalidInput(
            "ring.mail.reader='imap' is deferred; use reader='local' with LAN peer relay or mailpit"
                .to_owned(),
        ));
    }
    if !matches!(reader.as_str(), "local" | "mailpit" | "none") {
        return Err(SovereignError::InvalidInput(format!(
            "invalid ring.mail.reader '{reader}'"
        )));
    }

    let mailpit_api = non_empty_or(raw.mailpit_api.clone(), "http://127.0.0.1:8025");
    if reader == "mailpit" {
        let api_host = extract_url_host(&mailpit_api).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "invalid ring.mail.mailpit_api URL '{mailpit_api}'"
            ))
        })?;
        if !is_loopback_host_name(&api_host) {
            return Err(SovereignError::PolicyDenied(format!(
                "ring.mail host '{api_host}' must be a loopback host (external mail is disabled)"
            )));
        }
    }

    let mut send_delay_secs = raw.send_delay_secs.unwrap_or(10);
    if send_delay_secs > 60 {
        tracing::warn!(
            configured = send_delay_secs,
            clamped = 60,
            "ring.mail.send_delay_secs exceeds hard cap 60; clamping"
        );
        send_delay_secs = 60;
    }

    let demo_server = match resolve_optional(base_dir, raw.demo_server.bin.as_deref()) {
        Some(bin_path) => {
            let expected_sha = clean_opt(raw.demo_server.sha256.clone()).unwrap_or_default();
            if expected_sha.is_empty() {
                return Err(SovereignError::PolicyDenied(
                    "ring.mail.demo_server sha256 mismatch".to_owned(),
                ));
            }
            let actual_sha =
                sovereign_llm::compute_file_sha256_chunked(&bin_path).map_err(|_| {
                    SovereignError::PolicyDenied("ring.mail.demo_server sha256 mismatch".to_owned())
                })?;
            if actual_sha != expected_sha {
                return Err(SovereignError::PolicyDenied(
                    "ring.mail.demo_server sha256 mismatch".to_owned(),
                ));
            }
            Some(RingMailDemoServerConfig {
                bin: bin_path,
                sha256: expected_sha,
            })
        }
        None => None,
    };

    if demo_server.is_some() {
        if !is_loopback_host_name(&smtp_host) {
            return Err(SovereignError::PolicyDenied(
                "ring.mail.demo_server requires a loopback smtp_host".to_owned(),
            ));
        }
        let api_host = extract_url_host(&mailpit_api).ok_or_else(|| {
            SovereignError::InvalidInput(format!(
                "invalid ring.mail.mailpit_api URL '{mailpit_api}'"
            ))
        })?;
        if !is_loopback_host_name(&api_host) {
            return Err(SovereignError::PolicyDenied(
                "ring.mail.demo_server requires a loopback mailpit_api host".to_owned(),
            ));
        }
    }

    Ok(RingMailConfig {
        enabled,
        smtp_host,
        smtp_port,
        smtp_tls,
        smtp_username,
        from_address,
        allowed_recipient_domains,
        allowed_host_cidrs,
        ca_cert_path,
        relay_enabled,
        peers,
        local_domains,
        max_recipients: raw.max_recipients.unwrap_or(5),
        max_attachments: raw.max_attachments.unwrap_or(5),
        max_attachment_mb: raw.max_attachment_mb.unwrap_or(10),
        send_delay_secs,
        reader,
        mailpit_api,
        demo_server,
    })
}

fn is_loopback_host_name(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    false
}

fn extract_url_scheme_host_port(url: &str) -> Option<(&'static str, String, u16)> {
    let trimmed = url.trim();
    let (scheme, default_port, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        ("http", 80u16, r)
    } else {
        ("https", 443u16, trimmed.strip_prefix("https://")?)
    };
    let authority = rest.split('/').next()?;
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let (addr, after) = bracketed.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let port = if after.is_empty() {
            default_port
        } else {
            after.strip_prefix(':')?.parse::<u16>().ok()?
        };
        return Some((scheme, addr.to_owned(), port));
    }
    if let Some((host, port_str)) = authority.split_once(':') {
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((scheme, host.to_owned(), port));
    }
    Some((scheme, authority.to_owned(), default_port))
}

fn extract_url_host(url: &str) -> Option<String> {
    extract_url_scheme_host_port(url).map(|(_, host, _)| host)
}

#[cfg(test)]
mod cw04_vault_config_tests {
    use super::*;

    #[test]
    fn vault_section_defaults_and_parses() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cw04_cfg_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("workspace")).unwrap();
        let cfg_default = dir.join("default.toml");
        std::fs::write(
            &cfg_default,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded =
            SovereignConfig::load_with_env(Some(&cfg_default), None, None, None).unwrap();
        assert!(!loaded.vault.enabled);
        assert_eq!(loaded.vault.label_packs, vec!["pii".to_owned()]);
        assert_eq!(loaded.vault.digest_time, "23:30");
        assert!(loaded.vault.raw_db.ends_with("vault/raw.sqlite"));
        assert!(loaded.vault.drop_folder.is_none());

        let cfg_custom = dir.join("custom.toml");
        std::fs::write(
            &cfg_custom,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[vault]\nenabled = true\ndigest_time = \"02:00\"\nlabel_packs = [\"pii\", \"finance\"]\nretention_days = 30\n",
        )
        .unwrap();
        let custom =
            SovereignConfig::load_with_env(Some(&cfg_custom), None, None, None).unwrap();
        assert!(custom.vault.enabled);
        assert_eq!(custom.vault.digest_time, "02:00");
        assert_eq!(custom.vault.retention_days, 30);
        assert_eq!(
            custom.vault.label_packs,
            vec!["pii".to_owned(), "finance".to_owned()]
        );

        let cfg_bad = dir.join("bad.toml");
        std::fs::write(
            &cfg_bad,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[vault]\ndigest_time = \"25:99\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg_bad), None, None, None).unwrap_err();
        assert!(matches!(err, SovereignError::InvalidInput(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_discovery_candidates_follow_cli_env_data_user_exe_cwd_order() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_paths_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let cwd = root.join("cwd");
        let exe = root.join("bin");
        let data = root.join("data");
        let user = root.join("user-config").join("sovereign.toml");
        let cli = root.join("cli.toml");
        let env = root.join("env.toml");
        let expected = vec![
            cli.clone(),
            env.clone(),
            data.join("sovereign.toml"),
            user.clone(),
            exe.join("sovereign.toml"),
            cwd.join("sovereign.toml"),
        ];
        assert_eq!(
            config_search_paths(
                Some(&cli),
                Some(&env),
                Some(data.to_str().unwrap()),
                Some(&user),
                Some(&exe),
                &cwd,
            ),
            expected
        );
        for path in [
            data.join("sovereign.toml"),
            user.clone(),
            exe.join("sovereign.toml"),
            cwd.join("sovereign.toml"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "[server]\n").unwrap();
        }
        assert_eq!(
            select_config_path(
                None,
                None,
                Some(data.to_str().unwrap()),
                Some(&user),
                Some(&exe),
                &cwd
            ),
            Some(data.join("sovereign.toml"))
        );
        assert_eq!(
            select_config_path(None, None, None, Some(&user), Some(&exe), &cwd),
            Some(user.clone())
        );
        assert_eq!(
            select_config_path(None, None, None, None, Some(&exe), &cwd),
            Some(exe.join("sovereign.toml"))
        );
        assert_eq!(
            select_config_path(None, None, None, None, None, &cwd),
            Some(cwd.join("sovereign.toml"))
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn config_rejects_non_loopback_bind_host() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_bind_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let cfg = root.join("sovereign.toml");
        std::fs::write(
            &cfg,
            "[server]\nbind_host = \"0.0.0.0\"\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("bind_host"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn config_rejects_workspace_overlapping_asset_dirs() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_assets_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("workspace/gui")).unwrap();
        let cfg = root.join("sovereign.toml");
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nweb_gui_dist = \"./workspace/gui\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("workspace_root"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn demo_server_requires_both_hosts_to_be_loopback() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_mail_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("mailpit"), b"").unwrap();
        for (smtp, api) in [("0.0.0.0", "127.0.0.1"), ("127.0.0.1", "0.0.0.0")] {
            let cfg = root.join("sovereign.toml");
            std::fs::write(
                &cfg,
                format!(
                    "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"{smtp}\"\nsmtp_tls = \"starttls\"\nreader = \"none\"\nmailpit_api = \"http://{api}:8025\"\n[ring.mail.demo_server]\nbin = \"./mailpit\"\nsha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\n"
                ),
            )
            .unwrap();
            let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
            assert!(err.to_string().contains("loopback"));
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn non_loopback_mail_host_rejected_on_defaults_and_wildcard_cidrs() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_mail_loopback_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let cfg = root.join("sovereign.toml");

        // Default allowed_host_cidrs is loopback-only, so non-loopback fails even with TLS.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"mail.example.com\"\nsmtp_tls = \"starttls\"\nreader = \"none\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("loopback"), "err={err}");

        // Explicit wildcard cidrs are rejected by validate_mail_host_cidrs directly.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"mail.example.com\"\nsmtp_tls = \"starttls\"\nallowed_host_cidrs = [\"0.0.0.0/0\", \"::/0\"]\nreader = \"none\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("wildcard CIDR"), "err={err}");

        // mailpit_api remains strictly loopback even when private mail host CIDRs exist.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"127.0.0.1\"\nsmtp_tls = \"none\"\nallowed_host_cidrs = [\"10.0.0.0/24\"]\nreader = \"mailpit\"\nmailpit_api = \"http://10.0.0.5:8025\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("loopback"), "err={err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ring_mail_defaults_are_neutral_and_legacy_explicit_domains_parse() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_mail_defaults_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("workspace")).unwrap();
        let cfg = root.join("sovereign.toml");

        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap();
        assert_eq!(loaded.ring.mail.from_address, "ring@maos.local");
        assert_eq!(
            loaded.ring.mail.allowed_recipient_domains,
            vec!["maos.local".to_owned()]
        );
        assert_eq!(loaded.ring.mail.local_domains, vec!["maos.local".to_owned()]);
        assert_eq!(loaded.ring.mail.reader, "local");
        assert_eq!(
            loaded.ring.mail.allowed_host_cidrs,
            vec![
                IpCidr::parse("127.0.0.0/8").unwrap(),
                IpCidr::parse("::1/128").unwrap()
            ]
        );
        assert!(!loaded.ring.mail.relay_enabled);
        assert!(loaded.ring.mail.peers.is_empty());
        assert!(loaded.ring.mail.ca_cert_path.is_none());

        // Legacy explicit domain config parses without regression.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nfrom_address = \"ring@plant.local\"\nallowed_recipient_domains = [\"plant.local\"]\nreader = \"mailpit\"\n",
        )
        .unwrap();
        let legacy = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap();
        assert_eq!(legacy.ring.mail.from_address, "ring@plant.local");
        assert_eq!(
            legacy.ring.mail.allowed_recipient_domains,
            vec!["plant.local".to_owned()]
        );
        assert_eq!(legacy.ring.mail.reader, "mailpit");

        // IMAP reader remains explicitly deferred.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nreader = \"imap\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("reader='imap' is deferred"), "err={err}");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ring_mail_cidrs_validate_strictly_and_atomically() {
        let valid = validate_mail_host_cidrs(&[
            "127.0.0.0/8".to_owned(),
            "::1/128".to_owned(),
            "192.168.10.0/24".to_owned(),
            "10.0.0.5/32".to_owned(),
            "172.16.4.0/24".to_owned(),
            "fd00:1234:5678::/48".to_owned(),
        ])
        .unwrap();
        assert_eq!(valid.len(), 6);
        assert!(ip_in_cidrs("192.168.10.44".parse().unwrap(), &valid));
        assert!(ip_in_cidrs("::ffff:192.168.10.44".parse().unwrap(), &valid));
        assert!(ip_in_cidrs("fd00:1234:5678::1".parse().unwrap(), &valid));
        assert!(!ip_in_cidrs("8.8.8.8".parse().unwrap(), &valid));

        for bad in [
            vec![],
            vec!["".to_owned()],
            vec!["not-a-cidr".to_owned()],
            vec!["10.0.0.0/8".to_owned()],
            vec!["172.16.0.0/12".to_owned()],
            vec!["169.254.169.254/32".to_owned()],
            vec!["fe80::/64".to_owned()],
            vec!["fd00:1234::/32".to_owned()],
            vec!["224.0.0.0/24".to_owned()],
            vec!["ff02::/64".to_owned()],
            vec!["0.0.0.0/24".to_owned()],
            vec!["8.8.8.0/24".to_owned()],
            vec!["2001:db8::/48".to_owned()],
            vec!["::ffff:192.168.1.0/120".to_owned()],
            // Atomic failure when mixed with a valid entry:
            vec!["192.168.1.0/24".to_owned(), "8.8.8.8/32".to_owned()],
        ] {
            let res = validate_mail_host_cidrs(&bad);
            assert!(res.is_err(), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn ring_mail_lan_policy_isolates_server_lan_cidrs_enforces_tls_and_validates_peers() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_cfg_mail_lan_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("workspace")).unwrap();
        let cfg = root.join("sovereign.toml");

        // [server].lan_allowed_cidrs MUST NOT grant [ring.mail] permission.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nlan_allowed_cidrs = [\"192.168.1.0/24\"]\n[ring.mail]\nsmtp_host = \"192.168.1.50\"\nsmtp_tls = \"starttls\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("allowed_host_cidrs"), "err={err}");

        // Non-loopback SMTP with smtp_tls = "none" MUST fail even when CIDR matches.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nsmtp_host = \"192.168.1.50\"\nsmtp_tls = \"none\"\nallowed_host_cidrs = [\"192.168.1.0/24\"]\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("smtp_tls"), "err={err}");

        // Valid RFC1918 /24 with starttls + TLS LAN peer + ca_cert_path parses cleanly.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nenabled = true\nsmtp_host = \"192.168.1.50\"\nsmtp_port = 587\nsmtp_tls = \"starttls\"\nallowed_host_cidrs = [\"192.168.1.0/24\"]\nca_cert_path = \"./certs/lan-ca.pem\"\nrelay_enabled = true\nlocal_domains = [\"maos.local\", \"branch.local\"]\n[[ring.mail.peers]]\npeer_id = \"branch-a\"\nname = \"Branch A\"\nbase_url = \"https://192.168.1.60:7341\"\ncidr = \"192.168.1.0/24\"\ndomain = \"branch.local\"\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap();
        assert_eq!(loaded.ring.mail.mail_target_ports(), vec![587, 7341]);
        assert!(loaded
            .ring
            .mail
            .ca_cert_path
            .as_ref()
            .is_some_and(|p| p.ends_with("certs/lan-ca.pem") || p.ends_with("certs\\lan-ca.pem")));
        assert_eq!(loaded.ring.mail.peers.len(), 1);
        assert_eq!(loaded.ring.mail.peers[0].peer_id, "branch-a");

        // Enabled peer using http:// on non-loopback fails cleanly.
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nrelay_enabled = true\nsmtp_tls = \"tls\"\n[[ring.mail.peers]]\npeer_id = \"branch-a\"\nbase_url = \"http://192.168.1.60:7341\"\ncidr = \"192.168.1.0/24\"\ndomain = \"branch.local\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("https://"), "err={err}");

        // Enabled relay peer with non-loopback host still rejects smtp_tls = "none".
        std::fs::write(
            &cfg,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[ring.mail]\nrelay_enabled = true\nsmtp_host = \"127.0.0.1\"\nsmtp_tls = \"none\"\n[[ring.mail.peers]]\npeer_id = \"branch-a\"\nbase_url = \"https://192.168.1.60:7341\"\ncidr = \"192.168.1.0/24\"\ndomain = \"branch.local\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
        assert!(err.to_string().contains("smtp_tls"), "err={err}");

        let _ = std::fs::remove_dir_all(root);
    }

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

    #[test]
    fn lan_allowed_cidrs_rejects_wildcard_zero_prefix() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_lan_cidr_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("workspace")).unwrap();
        for cidr in ["0.0.0.0/0", "::/0"] {
            let cfg = dir.join("lan_bad.toml");
            std::fs::write(
                &cfg,
                format!(
                    "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\nlan_allowed_cidrs = [\"{cidr}\"]\n"
                ),
            )
            .unwrap();
            let err = SovereignConfig::load_with_env(Some(&cfg), None, None, None).unwrap_err();
            assert!(
                err.to_string().contains("wildcard CIDR"),
                "expected wildcard rejection for {cidr}, got: {err}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn code_config_defaults_and_parses_without_breaking_existing_configs() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_code_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let ws = dir.join("workspace");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let cfg_omitted = dir.join("omitted.toml");
        std::fs::write(
            &cfg_omitted,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded_omitted =
            SovereignConfig::load_with_env(Some(&cfg_omitted), None, None, None).unwrap();
        assert!(!loaded_omitted.code.enabled);
        assert!(loaded_omitted.code.repo_root.is_none());
        assert!(loaded_omitted.code.context_window.is_none());

        let cfg_present = dir.join("code.toml");
        std::fs::write(
            &cfg_present,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[code]\nenabled = true\nrepo_root = \"./workspace/repo\"\ncontext_window = 16384\n",
        )
        .unwrap();
        let loaded_present =
            SovereignConfig::load_with_env(Some(&cfg_present), None, None, None).unwrap();
        assert!(loaded_present.code.enabled);
        assert_eq!(
            loaded_present.code.repo_root.as_deref(),
            Some(ws.join("repo").as_path())
        );
        assert_eq!(loaded_present.code.context_window, Some(16384));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_config_defaults_and_verifies_sha256() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_voice_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let ws = dir.join("workspace");
        let data = dir.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let cfg_omitted = dir.join("omitted.toml");
        std::fs::write(
            &cfg_omitted,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&cfg_omitted), None, None, None).unwrap();
        assert!(!loaded.voice.enabled);
        assert_eq!(loaded.voice.hotkey, "Ctrl+Shift+S");
        assert_eq!(loaded.voice.engine, "whisper");
        assert_eq!(loaded.voice.sample_rate, 16_000);
        assert_eq!(loaded.voice.threads, 2);

        let model = dir.join("encoder_model.onnx");
        std::fs::write(&model, b"fake-onnx").unwrap();
        let good_sha = sovereign_llm::compute_file_sha256_chunked(&model).unwrap();

        let cfg_bad_sha = dir.join("bad_sha.toml");
        std::fs::write(
            &cfg_bad_sha,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[voice]\nenabled = true\nmodel_path = \"./encoder_model.onnx\"\nmodel_sha256 = \"0000\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&cfg_bad_sha), None, None, None).unwrap_err();
        assert!(err.to_string().contains("sha256"), "unexpected error: {err}");

        let cfg_good = dir.join("good.toml");
        std::fs::write(
            &cfg_good,
            format!(
                "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[voice]\nenabled = true\nengine = \"whisper\"\nmodel_path = \"./encoder_model.onnx\"\nmodel_sha256 = \"{good_sha}\"\n"
            ),
        )
        .unwrap();
        let ok = SovereignConfig::load_with_env(Some(&cfg_good), None, None, None).unwrap();
        assert!(ok.voice.enabled);
        assert_eq!(ok.voice.model_sha256.as_deref(), Some(good_sha.as_str()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dive_config_defaults_clamps_and_rejects_bad_mode() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_dive_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("workspace")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();

        // Omitted [dive]: disabled, dry_run default, CONTRACTS defaults.
        let omitted = dir.join("omitted.toml");
        std::fs::write(
            &omitted,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&omitted), None, None, None).unwrap();
        assert!(!loaded.dive.enabled);
        assert_eq!(loaded.dive.default_mode, "dry_run");
        assert_eq!(loaded.dive.lease_secs, 600);
        assert_eq!(loaded.dive.confirm_timeout_secs, 15);
        assert_eq!(loaded.dive.max_turns, 12);
        assert!(!loaded.dive.protected_apps.is_empty());
        let pc = loaded.dive.to_policy_config();
        assert_eq!(pc.lease_secs, 600);
        assert!(!pc.enabled);
        assert_eq!(pc.protected_apps.len(), loaded.dive.protected_apps.len());

        // lease_secs clamps into 60..=1800; bad mode is an error.
        let huge = dir.join("huge.toml");
        std::fs::write(
            &huge,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[dive]\nenabled = true\nlease_secs = 99999\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&huge), None, None, None).unwrap();
        assert!(loaded.dive.enabled);
        assert_eq!(loaded.dive.lease_secs, 1800);

        let bad = dir.join("bad.toml");
        std::fs::write(
            &bad,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n[dive]\ndefault_mode = \"yolo\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&bad), None, None, None).unwrap_err();
        assert!(err.to_string().contains("default_mode"), "unexpected: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tts_config_defaults_override_clamping_and_sha256_validation() {
        let dir = std::env::temp_dir().join(format!(
            "sovereign_cfg_tts_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("workspace")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();

        // 1. Omitted TTS fields default cleanly without probing %LOCALAPPDATA%.
        let omitted = dir.join("omitted.toml");
        std::fs::write(
            &omitted,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n",
        )
        .unwrap();
        let loaded = SovereignConfig::load_with_env(Some(&omitted), None, None, None).unwrap();
        assert!(!loaded.voice.tts_enabled);
        assert!(loaded.voice.tts_model_dir.is_none());
        assert_eq!(loaded.voice.tts_voice, "af_heart");
        assert!((loaded.voice.tts_speed - 1.0).abs() < 1e-6);
        assert_eq!(loaded.voice.tts_threads, 1);
        assert_eq!(loaded.voice.tts_config_sha256, PARADEE_CONFIG_SHA256);
        assert_eq!(loaded.voice.tts_model_sha256, PARADEE_INT8_ONNX_SHA256);
        assert_eq!(loaded.voice.tts_g2p_onnx_sha256, PARADEE_G2P_ONNX_SHA256);
        assert_eq!(loaded.voice.tts_g2p_json_sha256, PARADEE_G2P_JSON_GZ_SHA256);
        for digest in [
            PARADEE_CONFIG_SHA256,
            PARADEE_G2P_JSON_GZ_SHA256,
            PARADEE_G2P_ONNX_SHA256,
            PARADEE_INT8_ONNX_SHA256,
        ] {
            assert_eq!(digest.len(), 64, "digest must be 64 hex chars: {digest}");
            assert!(
                digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "digest must be lowercase hex: {digest}"
            );
        }

        // 2. Invalid voice rejected.
        let bad_voice = dir.join("bad_voice.toml");
        std::fs::write(
            &bad_voice,
            "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n[voice]\ntts_voice = \"unknown_voice\"\n",
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&bad_voice), None, None, None).unwrap_err();
        assert!(err.to_string().contains("tts_voice"), "err={err}");

        // 3. Create synthetic model bundle and verify [tts] overrides [voice].tts_* + clamps speed/threads.
        let bundle = dir.join("paradee");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("config.json"), b"cfg").unwrap();
        std::fs::write(bundle.join("paradee_int8.onnx"), b"model").unwrap();
        std::fs::write(bundle.join("g2p.onnx"), b"g2p").unwrap();
        std::fs::write(bundle.join("g2p.json.gz"), b"gz").unwrap();
        let s_cfg = sovereign_llm::compute_file_sha256_chunked(&bundle.join("config.json")).unwrap();
        let s_mod =
            sovereign_llm::compute_file_sha256_chunked(&bundle.join("paradee_int8.onnx")).unwrap();
        let s_g2p = sovereign_llm::compute_file_sha256_chunked(&bundle.join("g2p.onnx")).unwrap();
        let s_gz = sovereign_llm::compute_file_sha256_chunked(&bundle.join("g2p.json.gz")).unwrap();

        let override_cfg = dir.join("override.toml");
        std::fs::write(
            &override_cfg,
            format!(
                "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n\
                [voice]\ntts_enabled = false\ntts_voice = \"af_heart\"\ntts_speed = 0.9\ntts_threads = 2\n\n\
                [tts]\nenabled = true\nmodel_dir = \"./paradee\"\nvoice = \"bm_fable\"\nspeed = 9.0\nthreads = 99\n\
                config_sha256 = \"{s_cfg}\"\nmodel_sha256 = \"{s_mod}\"\ng2p_onnx_sha256 = \"{s_g2p}\"\ng2p_json_sha256 = \"{s_gz}\"\n"
            ),
        )
        .unwrap();
        let ok = SovereignConfig::load_with_env(Some(&override_cfg), None, None, None).unwrap();
        assert!(ok.voice.tts_enabled);
        assert_eq!(ok.voice.tts_voice, "bm_fable");
        assert!((ok.voice.tts_speed - 2.0).abs() < 1e-6);
        assert_eq!(ok.voice.tts_threads, 8);
        assert_eq!(ok.voice.tts_model_dir.as_deref(), Some(bundle.as_path()));

        // 4. Enabled TTS with mismatched digest fails closed.
        let bad_sha = dir.join("bad_sha.toml");
        std::fs::write(
            &bad_sha,
            format!(
                "[server]\ndata_dir = \"./data\"\nworkspace_root = \"./workspace\"\n\n\
                [tts]\nenabled = true\nmodel_dir = \"./paradee\"\n\
                config_sha256 = \"deadbeef\"\nmodel_sha256 = \"{s_mod}\"\ng2p_onnx_sha256 = \"{s_g2p}\"\ng2p_json_sha256 = \"{s_gz}\"\n"
            ),
        )
        .unwrap();
        let err = SovereignConfig::load_with_env(Some(&bad_sha), None, None, None).unwrap_err();
        assert!(matches!(err, SovereignError::PolicyDenied(_)), "err={err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
