//! Persistent terminal preferences (`<data_dir>/terminal_prefs.json`).
//!
//! Replaces GUI `localStorage` state (theme, density, motion, mouse, display prefs,
//! recent Code workspace folders, last active bot/view) with atomic temp+rename writes
//! and corrupt-file quarantine matching `server.rs::ChatSessionStore`.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const TERMINAL_PREFS_VERSION: u32 = 1;
pub const TERMINAL_PREFS_FILENAME: &str = "terminal_prefs.json";
pub const MAX_RECENT_CODE_FOLDERS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminalTheme {
    #[default]
    Obsidian,
    Slate,
    Light,
    HighContrast,
}

impl TerminalTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Slate => "slate",
            Self::Light => "light",
            Self::HighContrast => "high_contrast",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminalDensity {
    Compact,
    #[default]
    Comfortable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FacePref {
    #[default]
    Auto,
    Smooth,
    Simple,
    Initials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MotionMode {
    #[default]
    Auto,
    Full,
    Reduced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningVisibility {
    #[default]
    Off,
    On,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolActivityMode {
    Off,
    #[default]
    Summary,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayPrefs {
    #[serde(default)]
    pub reasoning: ReasoningVisibility,
    #[serde(default)]
    pub tool_activity: ToolActivityMode,
    #[serde(default)]
    pub developer_mode: bool,
}

impl Default for DisplayPrefs {
    fn default() -> Self {
        Self {
            reasoning: ReasoningVisibility::Off,
            tool_activity: ToolActivityMode::Summary,
            developer_mode: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalPrefs {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub theme: TerminalTheme,
    #[serde(default)]
    pub density: TerminalDensity,
    #[serde(default)]
    pub motion: MotionMode,
    #[serde(default)]
    pub faces: FacePref,
    #[serde(default = "default_true")]
    pub mouse: bool,
    #[serde(default)]
    pub display: DisplayPrefs,
    #[serde(default = "default_bot")]
    pub last_bot: String,
    #[serde(default = "default_view")]
    pub last_view: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub recent_code_folders: Vec<String>,
}

const fn default_version() -> u32 {
    TERMINAL_PREFS_VERSION
}

const fn default_true() -> bool {
    true
}

fn default_bot() -> String {
    "lead".to_owned()
}

fn default_view() -> String {
    "ring".to_owned()
}

impl Default for TerminalPrefs {
    fn default() -> Self {
        Self {
            version: TERMINAL_PREFS_VERSION,
            theme: TerminalTheme::Obsidian,
            density: TerminalDensity::Comfortable,
            motion: MotionMode::Auto,
            faces: FacePref::Auto,
            mouse: true,
            display: DisplayPrefs::default(),
            last_bot: default_bot(),
            last_view: default_view(),
            last_seen_at: None,
            recent_code_folders: Vec::new(),
        }
    }
}

impl TerminalPrefs {
    pub fn path_for(data_dir: &Path) -> PathBuf {
        data_dir.join(TERMINAL_PREFS_FILENAME)
    }

    pub fn normalize(&mut self) {
        self.version = TERMINAL_PREFS_VERSION;
        self.last_bot = self.last_bot.trim().to_owned();
        if self.last_bot.is_empty() || self.last_bot.len() > 64 {
            self.last_bot = default_bot();
        }
        self.last_view = self.last_view.trim().to_ascii_lowercase();
        if !is_valid_view_id(&self.last_view) {
            self.last_view = default_view();
        }
        let mut deduped = Vec::new();
        for raw in std::mem::take(&mut self.recent_code_folders) {
            let clean = raw.trim().to_owned();
            if clean.is_empty() || clean.bytes().any(|b| b.is_ascii_control()) {
                continue;
            }
            if deduped
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&clean))
            {
                continue;
            }
            deduped.push(clean);
            if deduped.len() >= MAX_RECENT_CODE_FOLDERS {
                break;
            }
        }
        self.recent_code_folders = deduped;
    }

    pub fn record_code_folder(&mut self, folder: &str) {
        let clean = folder.trim();
        if clean.is_empty() || clean.bytes().any(|b| b.is_ascii_control()) {
            return;
        }
        self.recent_code_folders
            .retain(|existing| !existing.eq_ignore_ascii_case(clean));
        self.recent_code_folders.insert(0, clean.to_owned());
        self.recent_code_folders.truncate(MAX_RECENT_CODE_FOLDERS);
    }

    pub fn load(path: &Path) -> Self {
        let raw = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                tracing::warn!("terminal prefs: failed reading '{}': {err}", path.display());
                return Self::default();
            }
        };
        match serde_json::from_str::<TerminalPrefs>(&raw) {
            Ok(mut prefs) => {
                prefs.normalize();
                prefs
            }
            Err(err) => {
                tracing::warn!(
                    "terminal prefs: invalid JSON in '{}': {err}; quarantining",
                    path.display()
                );
                quarantine_corrupt_file(path);
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        with_prefs_lock(path, || self.save_unlocked(path))
    }

    fn save_unlocked(&self, path: &Path) -> std::io::Result<()> {
        let mut normalized = self.clone();
        normalized.normalize();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let bytes = serde_json::to_vec_pretty(&normalized)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
        let tmp_path = PathBuf::from(tmp_os);
        let write_res = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&tmp_path, path)
        })();
        if write_res.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        write_res
    }

    /// Re-read from disk, apply a targeted mutation under an exclusive advisory
    /// file lock (preserving concurrent edits to other keys), and atomically write back.
    pub fn update_with_atomic<F>(path: &Path, mutate: F) -> Result<Self, std::io::Error>
    where
        F: FnOnce(&mut Self),
    {
        with_prefs_lock(path, || {
            let mut current = Self::load(path);
            mutate(&mut current);
            current.save_unlocked(path)?;
            Ok(current)
        })
    }

    /// Re-read from disk, update only `key` under an exclusive advisory file lock,
    /// and save atomically so concurrent CLI/TUI edits never clobber unrelated keys.
    pub fn update_field_atomic(path: &Path, key: &str, value: &str) -> Result<Self, String> {
        let lock_file = open_prefs_lock_file(path)
            .map_err(|e| format!("failed opening terminal prefs lock '{}': {e}", path.display()))?;
        lock_file
            .lock()
            .map_err(|e| format!("failed locking terminal prefs '{}': {e}", path.display()))?;
        let result = (|| {
            let mut current = Self::load(path);
            current.set_field(key, value)?;
            current
                .save_unlocked(path)
                .map_err(|e| format!("failed saving terminal prefs '{}': {e}", path.display()))?;
            Ok(current)
        })();
        let _ = lock_file.unlock();
        result
    }

    pub fn set_field(&mut self, key: &str, value: &str) -> Result<(), String> {
        let k = key.trim().to_ascii_lowercase();
        let v = value.trim();
        match k.as_str() {
            "theme" => {
                self.theme = match v.to_ascii_lowercase().as_str() {
                    "obsidian" => TerminalTheme::Obsidian,
                    "slate" => TerminalTheme::Slate,
                    "light" => TerminalTheme::Light,
                    "high_contrast" | "high-contrast" => TerminalTheme::HighContrast,
                    _ => {
                        return Err(
                            "theme must be one of: obsidian, slate, light, high_contrast".to_owned(),
                        )
                    }
                };
            }
            "density" => {
                self.density = match v.to_ascii_lowercase().as_str() {
                    "compact" => TerminalDensity::Compact,
                    "comfortable" => TerminalDensity::Comfortable,
                    _ => return Err("density must be one of: compact, comfortable".to_owned()),
                };
            }
            "motion" => {
                self.motion = match v.to_ascii_lowercase().as_str() {
                    "auto" => MotionMode::Auto,
                    "full" => MotionMode::Full,
                    "reduced" => MotionMode::Reduced,
                    _ => return Err("motion must be one of: auto, full, reduced".to_owned()),
                };
            }
            "faces" => {
                self.faces = match v.to_ascii_lowercase().as_str() {
                    "auto" => FacePref::Auto,
                    "smooth" => FacePref::Smooth,
                    "simple" => FacePref::Simple,
                    "initials" => FacePref::Initials,
                    _ => {
                        return Err(
                            "faces must be one of: auto, smooth, simple, initials".to_owned(),
                        )
                    }
                };
            }
            "mouse" => self.mouse = parse_bool(v, "mouse")?,
            "reasoning" | "display.reasoning" => {
                self.display.reasoning = match v.to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" => ReasoningVisibility::On,
                    "off" | "false" | "0" => ReasoningVisibility::Off,
                    _ => return Err("reasoning must be on or off".to_owned()),
                };
            }
            "tool_activity" | "display.tool_activity" => {
                self.display.tool_activity = match v.to_ascii_lowercase().as_str() {
                    "off" => ToolActivityMode::Off,
                    "summary" => ToolActivityMode::Summary,
                    "full" => ToolActivityMode::Full,
                    _ => return Err("tool_activity must be one of: off, summary, full".to_owned()),
                };
            }
            "developer_mode" | "display.developer_mode" => {
                self.display.developer_mode = parse_bool(v, "developer_mode")?;
            }
            "last_bot" => {
                if v.is_empty() || v.len() > 64 || v.bytes().any(|b| b.is_ascii_control()) {
                    return Err("last_bot must be 1..=64 printable characters".to_owned());
                }
                self.last_bot = v.to_owned();
            }
            "last_view" => {
                let lower = v.to_ascii_lowercase();
                if !is_valid_view_id(&lower) {
                    return Err(format!("unknown view id '{v}'"));
                }
                self.last_view = lower;
            }
            _ => {
                return Err(format!(
                    "unknown pref key '{key}' (valid: theme, density, motion, faces, mouse, reasoning, tool_activity, developer_mode, last_bot, last_view)"
                ));
            }
        }
        Ok(())
    }
}

fn parse_bool(raw: &str, name: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "on" | "1" | "yes" => Ok(true),
        "false" | "off" | "0" | "no" => Ok(false),
        _ => Err(format!("{name} must be true or false")),
    }
}

fn is_valid_view_id(view: &str) -> bool {
    matches!(
        view,
        "ring"
            | "code"
            | "routines"
            | "inbox"
            | "mail"
            | "contacts"
            | "library"
            | "vault"
            | "memory"
            | "settings"
            | "onboarding"
            | "chat"
            | "cockpit"
            | "evidence"
            | "knowledge"
            | "approvals"
            | "artifacts"
            | "models"
            | "audit"
            | "monitor"
            | "dive"
    )
}

fn open_prefs_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut lock_os = path.as_os_str().to_os_string();
    lock_os.push(".lock");
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(PathBuf::from(lock_os))
}

fn with_prefs_lock<T, F>(path: &Path, op: F) -> std::io::Result<T>
where
    F: FnOnce() -> std::io::Result<T>,
{
    let lock_file = open_prefs_lock_file(path)?;
    lock_file.lock()?;
    let res = op();
    let _ = lock_file.unlock();
    res
}

fn quarantine_corrupt_file(path: &Path) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut backup_os = path.as_os_str().to_os_string();
    backup_os.push(format!(".corrupt-{ts}"));
    let mut backup = PathBuf::from(backup_os);
    if backup.exists() {
        let mut alt_os = path.as_os_str().to_os_string();
        alt_os.push(format!(".corrupt-{ts}-{}", uuid::Uuid::new_v4().simple()));
        backup = PathBuf::from(alt_os);
    }
    let _ = std::fs::rename(path, &backup);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sovereign-term-prefs-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrip_and_recent_folder_dedup_cap() {
        let dir = temp_dir("roundtrip");
        let path = TerminalPrefs::path_for(&dir);
        let mut prefs = TerminalPrefs::load(&path);
        assert_eq!(prefs, TerminalPrefs::default());

        prefs.set_field("theme", "slate").unwrap();
        prefs.set_field("density", "compact").unwrap();
        prefs.set_field("reasoning", "on").unwrap();
        prefs.set_field("tool_activity", "full").unwrap();
        prefs.set_field("developer_mode", "true").unwrap();
        prefs.set_field("last_view", "code").unwrap();
        assert!(prefs.set_field("theme", "neon_rainbow").is_err());

        for i in 0..10 {
            prefs.record_code_folder(&format!("/repo/{i}"));
        }
        prefs.record_code_folder("/REPO/2");
        assert_eq!(prefs.recent_code_folders.len(), MAX_RECENT_CODE_FOLDERS);
        assert_eq!(prefs.recent_code_folders[0], "/REPO/2");

        prefs.save(&path).unwrap();
        let loaded = TerminalPrefs::load(&path);
        assert_eq!(loaded.theme, TerminalTheme::Slate);
        assert_eq!(loaded.density, TerminalDensity::Compact);
        assert_eq!(loaded.display.reasoning, ReasoningVisibility::On);
        assert_eq!(loaded.display.tool_activity, ToolActivityMode::Full);
        assert!(loaded.display.developer_mode);
        assert_eq!(loaded.last_view, "code");
        assert_eq!(loaded.recent_code_folders.len(), MAX_RECENT_CODE_FOLDERS);

        // Simulated concurrent edit: updating only `motion` preserves `theme` and `density`.
        let merged = TerminalPrefs::update_field_atomic(&path, "motion", "reduced").unwrap();
        assert_eq!(merged.theme, TerminalTheme::Slate);
        assert_eq!(merged.density, TerminalDensity::Compact);
        assert_eq!(merged.motion, MotionMode::Reduced);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_prefs_are_quarantined_and_reset_to_defaults() {
        let dir = temp_dir("corrupt");
        let path = TerminalPrefs::path_for(&dir);
        std::fs::write(&path, "{not valid json").unwrap();

        let loaded = TerminalPrefs::load(&path);
        assert_eq!(loaded, TerminalPrefs::default());
        assert!(!path.exists());
        let quarantined = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(quarantined);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_updates_preserve_all_fields() {
        let dir = temp_dir("concurrent");
        let path = TerminalPrefs::path_for(&dir);
        let mut threads = Vec::new();
        for i in 0..8 {
            let p = path.clone();
            threads.push(std::thread::spawn(move || {
                TerminalPrefs::update_with_atomic(&p, |prefs| {
                    prefs.record_code_folder(&format!("/repo/concurrent-{i}"));
                    match i {
                        0 => prefs.theme = TerminalTheme::Light,
                        1 => prefs.density = TerminalDensity::Compact,
                        2 => prefs.motion = MotionMode::Reduced,
                        3 => prefs.mouse = false,
                        4 => prefs.display.reasoning = ReasoningVisibility::On,
                        5 => prefs.display.tool_activity = ToolActivityMode::Full,
                        6 => prefs.display.developer_mode = true,
                        _ => prefs.last_view = "vault".to_owned(),
                    }
                })
                .unwrap();
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let loaded = TerminalPrefs::load(&path);
        assert_eq!(loaded.theme, TerminalTheme::Light);
        assert_eq!(loaded.density, TerminalDensity::Compact);
        assert_eq!(loaded.motion, MotionMode::Reduced);
        assert!(!loaded.mouse);
        assert_eq!(loaded.display.reasoning, ReasoningVisibility::On);
        assert_eq!(loaded.display.tool_activity, ToolActivityMode::Full);
        assert!(loaded.display.developer_mode);
        assert_eq!(loaded.last_view, "vault");
        assert_eq!(loaded.recent_code_folders.len(), 8);
        let _ = std::fs::remove_dir_all(dir);
    }
}
