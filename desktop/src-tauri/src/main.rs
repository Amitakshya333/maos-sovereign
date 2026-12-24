#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod win_platform;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_notification::NotificationExt;

const DEFAULT_ADDR: &str = "127.0.0.1:7341";

const CONFIG_CANDIDATES: [&str; 3] = [
    "sovereign.toml",
    "../sovereign.toml",
    "../../sovereign.toml",
];

const TOKEN_FALLBACK_CANDIDATES: [&str; 4] = [
    "data/daemon.token",
    "../data/daemon.token",
    "../../data/daemon.token",
    "daemon.token",
];

const DAEMON_BIN_CANDIDATES: [&str; 12] = [
    "target/release/sovereign.exe",
    "target/debug/sovereign.exe",
    "../target/release/sovereign.exe",
    "../target/debug/sovereign.exe",
    "../../target/release/sovereign.exe",
    "../../target/debug/sovereign.exe",
    "target/release/sovereign",
    "target/debug/sovereign",
    "../target/release/sovereign",
    "../target/debug/sovereign",
    "../../target/release/sovereign",
    "../../target/debug/sovereign",
];

fn is_http_200_status_line(raw: &str) -> bool {
    let Some(first_line) = raw.lines().next() else {
        return false;
    };
    let first_line = first_line.trim_end_matches('\r');
    if !first_line.starts_with("HTTP/1.") {
        return false;
    }
    let mut parts = first_line.split_ascii_whitespace();
    let Some(version) = parts.next() else {
        return false;
    };
    let Some(status_code) = parts.next() else {
        return false;
    };
    version.starts_with("HTTP/1.") && status_code == "200"
}

fn daemon_is_healthy(addr: &str) -> bool {
    let Ok(sock_addr) = addr.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&sock_addr, Duration::from_millis(350)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let req = format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0_u8; 512];
    let mut total = 0;
    while total < buf.len() {
        match stream.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if buf[..total].contains(&b'\n') {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let line_end = buf[..total]
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(total);
    std::str::from_utf8(&buf[..line_end])
        .map(is_http_200_status_line)
        .unwrap_or(false)
}

fn read_token_from_file(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn parse_toml_string_value(rhs: &str) -> Option<String> {
    let rhs = rhs.trim();
    if rhs.len() >= 2 && rhs.starts_with('"') && rhs.ends_with('"') {
        let inner = &rhs[1..rhs.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return None,
                }
            } else {
                out.push(ch);
            }
        }
        return if out.trim().is_empty() {
            None
        } else {
            Some(out)
        };
    }
    if rhs.len() >= 2 && rhs.starts_with('\'') && rhs.ends_with('\'') {
        let inner = &rhs[1..rhs.len() - 1];
        return if inner.trim().is_empty() {
            None
        } else {
            Some(inner.to_owned())
        };
    }
    None
}

fn resolve_against_config_dir(config_path: &Path, raw_dir: PathBuf) -> PathBuf {
    if raw_dir.is_absolute() {
        return raw_dir;
    }
    let Some(parent) = config_path.parent() else {
        return raw_dir;
    };
    if parent.as_os_str().is_empty() {
        return raw_dir;
    }
    let mut trimmed = PathBuf::new();
    let mut started = false;
    for comp in raw_dir.components() {
        if !started && matches!(comp, std::path::Component::CurDir) {
            continue;
        }
        started = true;
        trimmed.push(comp.as_os_str());
    }
    if trimmed.as_os_str().is_empty() {
        parent.to_path_buf()
    } else {
        parent.join(trimmed)
    }
}

fn parse_voice_hotkey_from_toml(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_voice = false;
    for line in content.lines() {
        let cleaned = strip_toml_comment(line).trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.starts_with('[') && cleaned.ends_with(']') {
            in_voice = !cleaned.starts_with("[[") && cleaned[1..cleaned.len() - 1].trim() == "voice";
            continue;
        }
        if !in_voice {
            continue;
        }
        if let Some((key, rhs)) = cleaned.split_once('=') {
            if key.trim() == "hotkey" {
                if let Some(val) = parse_toml_string_value(rhs) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_owned());
                    }
                }
            }
        }
    }
    None
}

fn voice_hotkey_string() -> String {
    find_canonical_config()
        .as_deref()
        .and_then(parse_voice_hotkey_from_toml)
        .unwrap_or_else(|| DEFAULT_DIVE_HOTKEY.to_owned())
}

fn parse_data_dir_from_toml(path: &Path) -> Option<PathBuf> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        TopLevel,
        Server,
        Other,
    }

    let content = fs::read_to_string(path).ok()?;
    let mut section = Section::TopLevel;
    let mut server_dir: Option<PathBuf> = None;
    let mut top_level_dir: Option<PathBuf> = None;

    for line in content.lines() {
        let cleaned = strip_toml_comment(line).trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.starts_with('[') && cleaned.ends_with(']') {
            if cleaned.starts_with("[[") && cleaned.ends_with("]]") {
                section = Section::Other;
            } else {
                let header = cleaned[1..cleaned.len() - 1].trim();
                section = if header == "server" {
                    Section::Server
                } else {
                    Section::Other
                };
            }
            continue;
        }

        if section == Section::Other {
            continue;
        }

        if let Some((key, rhs)) = cleaned.split_once('=') {
            if key.trim() == "data_dir" {
                if let Some(val) = parse_toml_string_value(rhs) {
                    let resolved = resolve_against_config_dir(path, PathBuf::from(val));
                    match section {
                        Section::Server => {
                            server_dir = Some(resolved);
                            break;
                        }
                        Section::TopLevel => {
                            if top_level_dir.is_none() {
                                top_level_dir = Some(resolved);
                            }
                        }
                        Section::Other => {}
                    }
                }
            }
        }
    }

    server_dir.or(top_level_dir)
}

fn collect_relative_token_candidates(base_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::<PathBuf>::new();
    let resolve = |rel: &str| match base_dir {
        Some(base) => base.join(rel),
        None => PathBuf::from(rel),
    };

    for cfg in CONFIG_CANDIDATES {
        let cfg_path = resolve(cfg);
        if let Some(dir) = parse_data_dir_from_toml(&cfg_path) {
            candidates.push(dir.join("daemon.token"));
        }
    }
    for rel in TOKEN_FALLBACK_CANDIDATES {
        candidates.push(resolve(rel));
    }
    candidates
}

fn non_empty_env_var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn find_daemon_token() -> Option<String> {
    if let Some(tok) = non_empty_env_var("MAOS_SOVEREIGN_TOKEN") {
        return Some(tok);
    }

    let mut candidates = Vec::<PathBuf>::new();
    if let Some(dir) = non_empty_env_var("MAOS_DATA_DIR") {
        candidates.push(PathBuf::from(dir).join("daemon.token"));
    }
    if let Some(cfg) = non_empty_env_var("SOVEREIGN_CONFIG").map(PathBuf::from) {
        if cfg.is_file() {
            if let Some(dir) = parse_data_dir_from_toml(&cfg) {
                candidates.push(dir.join("daemon.token"));
            }
        }
    }
    if let Some(local_app) = non_empty_env_var("LOCALAPPDATA") {
        let base = PathBuf::from(local_app);
        candidates.push(base.join("MAOS-Sovereign").join("daemon.token"));
        candidates.push(base.join("maos-sovereign").join("daemon.token"));
    }
    if let Some(xdg_data) = non_empty_env_var("XDG_DATA_HOME") {
        candidates.push(
            PathBuf::from(xdg_data)
                .join("maos-sovereign")
                .join("daemon.token"),
        );
    }
    if let Some(home) = non_empty_env_var("HOME") {
        let base = PathBuf::from(home);
        candidates.push(
            base.join("Library")
                .join("Application Support")
                .join("maos-sovereign")
                .join("daemon.token"),
        );
        candidates.push(base.join(".local/share/maos-sovereign/daemon.token"));
    }
    if let Some(cfg) = find_canonical_config() {
        if let Some(dir) = parse_data_dir_from_toml(&cfg) {
            candidates.push(dir.join("daemon.token"));
        }
    }
    // Fall back to legacy repo/relative paths only if no per-user OS data_dir token exists.
    candidates.extend(collect_relative_token_candidates(None));

    candidates
        .into_iter()
        .find_map(|p| read_token_from_file(&p))
}

fn resolve_confined_artifact_path(
    data_dir: &Path,
    artifact_id: &str,
    caller_user: &str,
    is_admin: bool,
) -> Result<PathBuf, String> {
    let id = artifact_id.trim();
    if id.is_empty() || id.contains("..") || id.contains('/') || id.contains('\\') {
        return Err("invalid artifact id".to_owned());
    }
    let artifacts_dir = fs::canonicalize(data_dir.join("artifacts"))
        .map_err(|e| format!("artifact directory unavailable: {e}"))?;
    let index_path = artifacts_dir.join("index.json");
    let index: serde_json::Value = serde_json::from_slice(
        &fs::read(&index_path).map_err(|e| format!("artifact index unavailable: {e}"))?,
    )
    .map_err(|e| format!("artifact index is invalid: {e}"))?;
    let record = index
        .get("artifacts")
        .and_then(|items| items.get(id))
        .ok_or_else(|| "artifact not found".to_owned())?;
    let owner = record
        .get("owner_user_id")
        .and_then(serde_json::Value::as_str);
    if !is_admin && owner != Some(caller_user) {
        return Err("artifact is not owned by caller".to_owned());
    }
    let registered_path = record
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "artifact path is missing".to_owned())?;
    let relative = registered_path
        .strip_prefix("artifacts/")
        .unwrap_or(registered_path);
    let candidate = Path::new(relative);
    if candidate.is_absolute() {
        return Err("artifact path must be relative".to_owned());
    }
    let path = fs::canonicalize(artifacts_dir.join(candidate))
        .map_err(|e| format!("artifact file unavailable: {e}"))?;
    if !path.starts_with(&artifacts_dir) || !path.is_file() {
        return Err("artifact path escapes artifacts directory".to_owned());
    }
    Ok(path)
}

fn collect_relative_daemon_bins(base_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut bins = Vec::<PathBuf>::new();
    for rel in DAEMON_BIN_CANDIDATES {
        let p = match base_dir {
            Some(base) => base.join(rel),
            None => PathBuf::from(rel),
        };
        if p.exists() {
            bins.push(p);
        }
    }
    bins
}

fn extract_url_with_token(line: &str) -> Option<String> {
    let start = line.find("http://").or_else(|| line.find("https://"))?;
    let candidate = line[start..]
        .split_whitespace()
        .next()?
        .trim_end_matches([',', ';', ')', ']', '"', '\'']);
    if candidate.contains("?token=") {
        let parsed = tauri::Url::parse(candidate).ok()?;
        let has_nonempty_token = parsed
            .query_pairs()
            .any(|(k, v)| k == "token" && !v.trim().is_empty());
        if has_nonempty_token {
            return Some(parsed.to_string());
        }
    }
    None
}

fn collect_canonical_config_candidates(
    sovereign_config_env: Option<&str>,
    maos_data_dir_env: Option<&str>,
    local_appdata_env: Option<&str>,
    exe_dir: Option<&Path>,
    cwd_base: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::<PathBuf>::new();
    if let Some(env_cfg) = sovereign_config_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.push(PathBuf::from(env_cfg));
    }
    if let Some(data_dir) = maos_data_dir_env.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(data_dir).join("sovereign.toml"));
    }
    if let Some(local_app) = local_appdata_env.map(str::trim).filter(|s| !s.is_empty()) {
        let base = PathBuf::from(local_app);
        candidates.push(base.join("MAOS-Sovereign").join("sovereign.toml"));
        candidates.push(base.join("maos-sovereign").join("sovereign.toml"));
    }
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("sovereign.toml"));
    }
    for rel in CONFIG_CANDIDATES {
        let p = match cwd_base {
            Some(base) => base.join(rel),
            None => PathBuf::from(rel),
        };
        candidates.push(p);
    }
    candidates
}

fn find_canonical_config_with(
    sovereign_config_env: Option<&str>,
    maos_data_dir_env: Option<&str>,
    local_appdata_env: Option<&str>,
    exe_dir: Option<&Path>,
    cwd_base: Option<&Path>,
) -> Option<PathBuf> {
    collect_canonical_config_candidates(
        sovereign_config_env,
        maos_data_dir_env,
        local_appdata_env,
        exe_dir,
        cwd_base,
    )
    .into_iter()
    .find(|p| p.is_file())
    .map(|p| fs::canonicalize(&p).unwrap_or(p))
}

fn find_canonical_config() -> Option<PathBuf> {
    let sovereign_config_env = non_empty_env_var("SOVEREIGN_CONFIG");
    let maos_data_dir_env = non_empty_env_var("MAOS_DATA_DIR");
    let local_appdata_env = non_empty_env_var("LOCALAPPDATA");
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    find_canonical_config_with(
        sovereign_config_env.as_deref(),
        maos_data_dir_env.as_deref(),
        local_appdata_env.as_deref(),
        exe_dir.as_deref(),
        None,
    )
}

fn desktop_data_dir_from(
    maos_data_dir_env: Option<&str>,
    canonical_config: Option<&Path>,
) -> PathBuf {
    if let Some(env_dir) = maos_data_dir_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return PathBuf::from(env_dir);
    }
    if let Some(cfg) = canonical_config {
        if let Some(parsed) = parse_data_dir_from_toml(cfg) {
            return parsed;
        }
        // Installed configs (e.g. %LOCALAPPDATA%\MAOS-Sovereign\sovereign.toml)
        // omit `data_dir` and store daemon state beside `sovereign.toml`.
        if let Some(parent) = cfg.parent().filter(|p| !p.as_os_str().is_empty()) {
            return parent.to_path_buf();
        }
    }
    PathBuf::from("data")
}

fn desktop_data_dir() -> PathBuf {
    let env_dir = non_empty_env_var("MAOS_DATA_DIR");
    let cfg = find_canonical_config();
    desktop_data_dir_from(env_dir.as_deref(), cfg.as_deref())
}

fn build_daemon_command(bin: &Path, daemon_args: &[String]) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(daemon_args).stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Hide the console window when a GUI Windows-subsystem parent spawns console sovereign.exe.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn spawn_daemon_if_needed(addr: &str) -> (Option<Child>, Option<String>) {
    if daemon_is_healthy(addr) {
        return (None, None);
    }

    let mut bins = Vec::<PathBuf>::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bins.push(dir.join(if cfg!(windows) {
                "sovereign.exe"
            } else {
                "sovereign"
            }));
        }
    }
    bins.extend(collect_relative_daemon_bins(None));
    bins.push(PathBuf::from("sovereign"));

    let mut daemon_args = vec!["daemon".to_owned()];
    if let Some(cfg) = find_canonical_config() {
        daemon_args.push("--config".to_owned());
        daemon_args.push(cfg.to_string_lossy().into_owned());
    }
    if let Some(data_dir) = non_empty_env_var("MAOS_DATA_DIR") {
        daemon_args.push("--data-dir".to_owned());
        daemon_args.push(data_dir);
    }

    for bin in bins {
        let mut cmd = build_daemon_command(&bin, &daemon_args);
        cmd.env("MAOS_DESKTOP_PID", std::process::id().to_string());
        if let Ok(mut child) = cmd.spawn() {
            let (url_tx, url_rx) = mpsc::channel::<String>();
            if let Some(stdout) = child.stdout.take() {
                thread::spawn(move || {
                    let reader = BufReader::new(stdout);
                    let mut sent = false;
                    for line in reader.lines().map_while(|r| r.ok()) {
                        if !sent {
                            if let Some(url) = extract_url_with_token(&line) {
                                let _ = url_tx.send(url);
                                sent = true;
                            }
                        }
                    }
                });
            }

            let mut spawned_url = None;
            for _ in 0..35 {
                if spawned_url.is_none() {
                    if let Ok(url) = url_rx.try_recv() {
                        spawned_url = Some(url);
                    }
                }
                if daemon_is_healthy(addr)
                    && (spawned_url.is_some() || find_daemon_token().is_some())
                {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
            if spawned_url.is_none() {
                if let Ok(url) = url_rx.try_recv() {
                    spawned_url = Some(url);
                }
            }
            return (Some(child), spawned_url);
        }
    }
    (None, None)
}

fn resolve_target_url(addr: &str, spawned_url: Option<&str>) -> WebviewUrl {
    if daemon_is_healthy(addr) {
        if let Some(url) = spawned_url {
            if let Ok(parsed) = tauri::Url::parse(url) {
                return WebviewUrl::External(parsed);
            }
        }
        let url_str = match find_daemon_token() {
            Some(tok) => format!("http://{addr}/?token={tok}"),
            None => format!("http://{addr}/"),
        };
        if let Ok(parsed) = tauri::Url::parse(&url_str) {
            return WebviewUrl::External(parsed);
        }
    }
    WebviewUrl::App(PathBuf::from("index.html"))
}

// --- Ring & Notch overlay shells (RING-06, GUI.md G2, PLATFORMS.md P1/P2/P8) ---
const RING_WINDOW_LABEL: &str = "ring";
const RING_WINDOW_W: f64 = 480.0;
const RING_WINDOW_H: f64 = 680.0;
const RING_WINDOW_EXPANDED_W: f64 = 740.0;
const RING_WINDOW_EXPANDED_H: f64 = 760.0;
const RING_WINDOW_MIN_W: f64 = 380.0;
const RING_WINDOW_MIN_H: f64 = 480.0;
const RING_MARGIN: f64 = 24.0;
const RING_HOTKEY_ENV: &str = "MAOS_RING_HOTKEY";

const NOTCH_WINDOW_LABEL: &str = "notch";
const NOTCH_DEFAULT_W: f64 = 120.0;
const NOTCH_DEFAULT_H: f64 = 32.0;
const NOTCH_DEFAULT_CORNER_RADIUS: f64 = 16.0;
const NOTCH_TOP_MARGIN: f64 = 8.0;
const NOTCH_FULLSCREEN_POLL_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_COMPOSER_HOTKEY: &str = "Ctrl+Alt+Space";
/// Dive hold-to-talk (CONTRACTS [voice].hotkey default; overridden by [voice].hotkey in sovereign.toml).
const DEFAULT_DIVE_HOTKEY: &str = "Ctrl+Shift+S";
const COMPOSER_HOTKEY_ENV: &str = "MAOS_NOTCH_HOTKEY";
const COMPOSER_HOTKEY_ALT_ENV: &str = "MAOS_COMPOSER_HOTKEY";

// --- Main window shell (W-01): frameless 40 px custom titlebar, matching the
// ring overlay. Native OS decorations stay off; caption buttons, drag regions
// and the 40 px bar live in web-gui Header behind `tauri:*-drag` regions.
const MAIN_WINDOW_DECORATIONS: bool = false;

#[derive(Debug, Clone)]
struct RingShellConfig {
    enabled: bool,
    hotkey: String,
    composer_hotkey: String,
    notch_enabled: bool,
    notch_auto_hide_when_idle: bool,
    notch_monitor_mode: String,
    notch_expand_for_approvals: bool,
    notch_show_clipboard_chip: bool,
    notch_privacy_breach: bool,
}

impl RingShellConfig {
    fn disabled() -> Self {
        Self {
            enabled: false,
            hotkey: String::new(),
            composer_hotkey: DEFAULT_COMPOSER_HOTKEY.to_owned(),
            notch_enabled: false,
            notch_auto_hide_when_idle: false,
            notch_monitor_mode: "main".to_owned(),
            notch_expand_for_approvals: true,
            notch_show_clipboard_chip: true,
            notch_privacy_breach: false,
        }
    }
}

/// One config fetch: a decisive answer, or a transient failure worth a retry.
enum RingFetch {
    Answered(RingShellConfig),
    Transient,
}

fn decide_ring_fetch(status: u16, body: &str) -> RingFetch {
    if status != 200 {
        return RingFetch::Answered(RingShellConfig::disabled());
    }
    let parsed: serde_json::Result<serde_json::Value> = serde_json::from_str(body);
    match parsed {
        Ok(v) => {
            let enabled = v.get("enabled").and_then(|e| e.as_bool()).unwrap_or(false);
            let hotkey = v
                .get("hotkey")
                .and_then(|h| h.as_str())
                .unwrap_or("")
                .to_owned();
            let composer_hotkey = v
                .get("composer_hotkey")
                .or_else(|| v.get("notch_hotkey"))
                .and_then(|h| h.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_COMPOSER_HOTKEY)
                .to_owned();
            let notch_enabled = v
                .get("notch_enabled")
                .and_then(|e| e.as_bool())
                .unwrap_or(enabled);
            let notch_auto_hide_when_idle = v
                .get("notch_auto_hide_when_idle")
                .or_else(|| v.get("auto_hide_when_idle"))
                .and_then(|e| e.as_bool())
                .unwrap_or(false);
            let notch_monitor_mode = v
                .get("notch_monitor_mode")
                .or_else(|| v.get("monitor_mode"))
                .and_then(|m| m.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("main")
                .to_owned();
            let notch_expand_for_approvals = v
                .get("expand_for_approvals")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);
            let notch_show_clipboard_chip = v
                .get("show_clipboard_chip")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);
            let notch_privacy_breach = v
                .get("privacy_breach")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            RingFetch::Answered(RingShellConfig {
                enabled,
                hotkey,
                composer_hotkey,
                notch_enabled,
                notch_auto_hide_when_idle,
                notch_monitor_mode,
                notch_expand_for_approvals,
                notch_show_clipboard_chip,
                notch_privacy_breach,
            })
        }
        Err(_) => RingFetch::Answered(RingShellConfig::disabled()),
    }
}

/// Resolve a daemon address, accepting hostnames like `localhost:7341`
/// (a bare `SocketAddr` parse rejects those).
fn resolve_socket_addr(addr: &str) -> Option<SocketAddr> {
    addr.to_socket_addrs().ok()?.next()
}

/// Session token from a daemon-spawned URL (`http://host:port/?token=...`).
fn token_from_url(url: &str) -> Option<String> {
    let query = url.split('?').nth(1)?;
    for pair in query.split('&') {
        if let Some(v) = pair.strip_prefix("token=") {
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

/// `host:port` authority of a daemon-spawned URL, if it has one.
fn addr_from_url(url: &str) -> Option<String> {
    let after_scheme = url.split("://").nth(1)?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.contains(':') && !authority.is_empty() {
        Some(authority.to_owned())
    } else {
        None
    }
}

fn fetch_ring_shell_config_once(addr: &str, token: &str) -> RingFetch {
    let Some(sock) = resolve_socket_addr(addr) else {
        return RingFetch::Transient;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&sock, Duration::from_millis(1500)) else {
        return RingFetch::Transient;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "GET /api/ring/config HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return RingFetch::Transient;
    }
    let mut buf = vec![0_u8; 65536];
    let mut raw = Vec::new();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                break
            }
            Err(_) => return RingFetch::Transient,
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("");
    let payload = parts.next().unwrap_or("");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    if status == 0 {
        return RingFetch::Transient;
    }
    decide_ring_fetch(status, payload)
}

/// Bounded retries (L-04): a daemon that accepts TCP but never answers
/// /api/ring/config must not hang shell startup forever.
const RING_CONFIG_MAX_ATTEMPTS: usize = 6;

fn fetch_ring_shell_config(addr: &str, token: &str) -> RingShellConfig {
    for attempt in 1..=RING_CONFIG_MAX_ATTEMPTS {
        match fetch_ring_shell_config_once(addr, token) {
            RingFetch::Answered(cfg) => return cfg,
            RingFetch::Transient => {
                if attempt == RING_CONFIG_MAX_ATTEMPTS {
                    eprintln!(
                        "[ring] daemon did not answer /api/ring/config after {RING_CONFIG_MAX_ATTEMPTS} attempts; Ring off"
                    );
                    return RingShellConfig::disabled();
                }
                eprintln!("[ring] daemon did not answer /api/ring/config; retrying in 5 s");
                thread::sleep(Duration::from_secs(5));
            }
        }
    }
    RingShellConfig::disabled()
}

/// Ring config, resolved before the builder. A down daemon means Ring off
/// (the main window still shows its fallback page, exactly as today).
fn ring_shell_config(addr: &str, token: &str) -> RingShellConfig {
    if !daemon_is_healthy(addr) {
        return RingShellConfig::disabled();
    }
    fetch_ring_shell_config(addr, token)
}

fn ring_overlay_url(addr: &str, token: &str, opaque: bool) -> String {
    if token.is_empty() {
        return format!("http://{addr}#/ring-overlay");
    }
    if opaque {
        format!("http://{addr}/?token={token}&opaque=1#/ring-overlay")
    } else {
        format!("http://{addr}/?token={token}#/ring-overlay")
    }
}

fn notch_overlay_url(addr: &str, token: &str, opaque: bool) -> String {
    if token.is_empty() {
        return format!("http://{addr}#/notch");
    }
    if opaque {
        format!("http://{addr}/?token={token}&opaque=1#/notch")
    } else {
        format!("http://{addr}/?token={token}#/notch")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RingWindowRect {
    logical_x: f64,
    logical_y: f64,
    logical_w: f64,
    logical_h: f64,
    physical_x: i32,
    physical_y: i32,
}

fn sanitize_scale_factor(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Convert a monitor's physical work area and DPI scale factor into a clamped
/// bottom-right overlay rectangle (in logical DIPs plus physical target origin)
/// that always fits within the visible screen area.
fn ring_overlay_rect_for_monitor_sized(
    wa_x: i32,
    wa_y: i32,
    wa_w: u32,
    wa_h: u32,
    scale_factor: f64,
    target_w: f64,
    target_h: f64,
) -> RingWindowRect {
    let scale = sanitize_scale_factor(scale_factor);
    let mon_x = wa_x as f64 / scale;
    let mon_y = wa_y as f64 / scale;
    let mon_w = wa_w as f64 / scale;
    let mon_h = wa_h as f64 / scale;

    let logical_w = target_w
        .min((mon_w - RING_MARGIN * 2.0).max(RING_WINDOW_MIN_W))
        .min(mon_w.max(1.0));
    let logical_h = target_h
        .min((mon_h - RING_MARGIN * 2.0).max(RING_WINDOW_MIN_H))
        .min(mon_h.max(1.0));

    let max_x = mon_x + (mon_w - logical_w).max(0.0);
    let max_y = mon_y + (mon_h - logical_h).max(0.0);
    let logical_x = (mon_x + mon_w - logical_w - RING_MARGIN).clamp(mon_x, max_x);
    let logical_y = (mon_y + mon_h - logical_h - RING_MARGIN).clamp(mon_y, max_y);

    let phys_w = (logical_w * scale).round();
    let phys_h = (logical_h * scale).round();
    let phys_margin = (RING_MARGIN * scale).round();
    let phys_mon_x = wa_x as f64;
    let phys_mon_y = wa_y as f64;
    let phys_max_x = phys_mon_x + (wa_w as f64 - phys_w).max(0.0);
    let phys_max_y = phys_mon_y + (wa_h as f64 - phys_h).max(0.0);
    let physical_x = (phys_mon_x + wa_w as f64 - phys_w - phys_margin)
        .clamp(phys_mon_x, phys_max_x)
        .round() as i32;
    let physical_y = (phys_mon_y + wa_h as f64 - phys_h - phys_margin)
        .clamp(phys_mon_y, phys_max_y)
        .round() as i32;

    RingWindowRect {
        logical_x,
        logical_y,
        logical_w,
        logical_h,
        physical_x,
        physical_y,
    }
}

/// Convert a monitor's physical work area and DPI scale factor into a clamped,
/// pixel-centered top-center notch rectangle positioned at `y = mon_y + 8.0`
/// within the monitor's work area.
fn notch_rect_for_monitor(
    wa_x: i32,
    wa_y: i32,
    wa_w: u32,
    wa_h: u32,
    scale_factor: f64,
    target_w: f64,
    target_h: f64,
) -> RingWindowRect {
    let scale = sanitize_scale_factor(scale_factor);
    let mon_x = wa_x as f64 / scale;
    let mon_y = wa_y as f64 / scale;
    let mon_w = (wa_w as f64 / scale).max(1.0);
    let mon_h = (wa_h as f64 / scale).max(1.0);

    let clean_w = if target_w.is_finite() {
        target_w
    } else {
        NOTCH_DEFAULT_W
    };
    let clean_h = if target_h.is_finite() {
        target_h
    } else {
        NOTCH_DEFAULT_H
    };
    let logical_w = clean_w.max(1.0).min(mon_w);
    let logical_h = clean_h
        .max(1.0)
        .min((mon_h - NOTCH_TOP_MARGIN).max(1.0))
        .min(mon_h);

    let max_x = mon_x + (mon_w - logical_w).max(0.0);
    let max_y = mon_y + (mon_h - logical_h).max(0.0);
    let logical_x = (mon_x + (mon_w - logical_w) * 0.5).clamp(mon_x, max_x);
    let logical_y = (mon_y + NOTCH_TOP_MARGIN).clamp(mon_y, max_y);

    let phys_w = (logical_w * scale).round();
    let phys_h = (logical_h * scale).round();
    let phys_margin_y = (NOTCH_TOP_MARGIN * scale).round();
    let phys_mon_x = wa_x as f64;
    let phys_mon_y = wa_y as f64;
    let phys_max_x = phys_mon_x + (wa_w as f64 - phys_w).max(0.0);
    let phys_max_y = phys_mon_y + (wa_h as f64 - phys_h).max(0.0);
    let physical_x = (phys_mon_x + (wa_w as f64 - phys_w) * 0.5)
        .clamp(phys_mon_x, phys_max_x)
        .round() as i32;
    let physical_y = (phys_mon_y + phys_margin_y)
        .clamp(phys_mon_y, phys_max_y)
        .round() as i32;

    RingWindowRect {
        logical_x,
        logical_y,
        logical_w,
        logical_h,
        physical_x,
        physical_y,
    }
}

fn ring_overlay_rect_for_monitor(
    wa_x: i32,
    wa_y: i32,
    wa_w: u32,
    wa_h: u32,
    scale_factor: f64,
) -> RingWindowRect {
    ring_overlay_rect_for_monitor_sized(
        wa_x,
        wa_y,
        wa_w,
        wa_h,
        scale_factor,
        RING_WINDOW_W,
        RING_WINDOW_H,
    )
}

/// Bottom-right of a logical monitor rectangle, 24 logical px from right and bottom.
#[cfg_attr(not(test), allow(dead_code))]
fn ring_overlay_position(mon_x: f64, mon_y: f64, mon_w: f64, mon_h: f64) -> (f64, f64) {
    let rect = ring_overlay_rect_for_monitor(
        mon_x.round() as i32,
        mon_y.round() as i32,
        mon_w.max(1.0).round() as u32,
        mon_h.max(1.0).round() as u32,
        1.0,
    );
    (rect.logical_x, rect.logical_y)
}

fn monitor_work_area_or_bounds(m: &tauri::Monitor) -> (i32, i32, u32, u32, f64) {
    let wa = m.work_area();
    let scale = sanitize_scale_factor(m.scale_factor());
    if wa.size.width > 0 && wa.size.height > 0 {
        (
            wa.position.x,
            wa.position.y,
            wa.size.width,
            wa.size.height,
            scale,
        )
    } else {
        let p = m.position();
        let s = m.size();
        (p.x, p.y, s.width, s.height, scale)
    }
}

/// Monitor under the cursor, else the primary one, else a 1080p fallback,
/// returned as a DPI-aware Ring overlay rectangle with custom target logical size.
fn pick_ring_rect_sized(app: &tauri::AppHandle, target_w: f64, target_h: f64) -> RingWindowRect {
    let cursor = app.cursor_position().ok();
    let monitors = app.available_monitors().unwrap_or_default();
    if let Some(c) = cursor {
        for m in &monitors {
            let p = m.position();
            let s = m.size();
            let (mx, my, mw, mh) = (p.x as f64, p.y as f64, s.width as f64, s.height as f64);
            if c.x >= mx && c.x < mx + mw && c.y >= my && c.y < my + mh {
                let (wx, wy, ww, wh, scale) = monitor_work_area_or_bounds(m);
                return ring_overlay_rect_for_monitor_sized(
                    wx, wy, ww, wh, scale, target_w, target_h,
                );
            }
        }
    }
    if let Ok(Some(m)) = app.primary_monitor() {
        let (wx, wy, ww, wh, scale) = monitor_work_area_or_bounds(&m);
        return ring_overlay_rect_for_monitor_sized(wx, wy, ww, wh, scale, target_w, target_h);
    }
    ring_overlay_rect_for_monitor_sized(0, 0, 1920, 1080, 1.0, target_w, target_h)
}

/// Monitor under the cursor, else the primary one, else a 1080p fallback,
/// returned as a DPI-aware Ring overlay rectangle.
fn pick_ring_rect(app: &tauri::AppHandle) -> RingWindowRect {
    pick_ring_rect_sized(app, RING_WINDOW_W, RING_WINDOW_H)
}

fn window_needs_reposition(
    win_x: i32,
    win_y: i32,
    win_w: u32,
    win_h: u32,
    work_areas: &[(i32, i32, u32, u32)],
) -> bool {
    if work_areas.is_empty() {
        return false;
    }
    let wx2 = win_x as i64 + win_w as i64;
    let wy2 = win_y as i64 + win_h as i64;
    !work_areas.iter().any(|&(ax, ay, aw, ah)| {
        win_x >= ax && win_y >= ay && wx2 <= ax as i64 + aw as i64 && wy2 <= ay as i64 + ah as i64
    })
}

fn ensure_ring_on_screen(app: &tauri::AppHandle, window: &tauri::WebviewWindow) {
    let Ok(pos) = window.outer_position() else {
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    let work_areas: Vec<(i32, i32, u32, u32)> = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let (wx, wy, ww, wh, _) = monitor_work_area_or_bounds(m);
            (wx, wy, ww, wh)
        })
        .collect();
    if window_needs_reposition(pos.x, pos.y, size.width, size.height, &work_areas) {
        let rect = pick_ring_rect(app);
        let _ = window.set_size(tauri::LogicalSize::new(rect.logical_w, rect.logical_h));
        let _ = window.set_position(tauri::PhysicalPosition::new(
            rect.physical_x,
            rect.physical_y,
        ));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SecondInstanceAction {
    ToggleRing,
    FocusMain,
}

fn second_instance_action(args: &[String]) -> SecondInstanceAction {
    if args.iter().any(|a| a == "--ring") {
        SecondInstanceAction::ToggleRing
    } else {
        SecondInstanceAction::FocusMain
    }
}

/// Wayland cannot grab a global key (P1): the overlay is reached through a
/// desktop-environment shortcut bound to `maos-sovereign-desktop --ring`,
/// forwarded by single-instance to the running app.
#[derive(Debug, PartialEq, Eq)]
enum HotkeyMode {
    Register,
    ArgvOnly,
}

fn hotkey_mode() -> HotkeyMode {
    hotkey_mode_for_session(std::env::var("XDG_SESSION_TYPE").ok())
}

fn hotkey_mode_for_session(session: Option<String>) -> HotkeyMode {
    if session.as_deref() == Some("wayland") {
        HotkeyMode::ArgvOnly
    } else {
        HotkeyMode::Register
    }
}

/// Opaque page (and window) only where transparency cannot work: X11 without
/// an explicit opt-out. macOS is transparent through macOSPrivateApi (P2).
fn overlay_opaque() -> bool {
    overlay_opaque_for_session(
        std::env::var("XDG_SESSION_TYPE").ok(),
        std::env::var("MAOS_RING_OPAQUE").ok(),
    )
}

fn overlay_opaque_for_session(session: Option<String>, override_flag: Option<String>) -> bool {
    if session.as_deref() != Some("x11") {
        return false;
    }
    override_flag.as_deref() != Some("0")
}

/// Env override wins over the daemon hotkey string.
fn ring_hotkey_string(config_hotkey: &str) -> String {
    ring_hotkey_with_override(config_hotkey, std::env::var(RING_HOTKEY_ENV).ok())
}

fn ring_hotkey_with_override(config_hotkey: &str, env: Option<String>) -> String {
    match env {
        Some(v) if !v.trim().is_empty() => v,
        _ => config_hotkey.to_owned(),
    }
}

/// Env override (`MAOS_NOTCH_HOTKEY` / `MAOS_COMPOSER_HOTKEY`) wins over config;
/// falls back to `Ctrl+Alt+Space`.
fn composer_hotkey_string(config_hotkey: &str) -> String {
    let env = non_empty_env_var(COMPOSER_HOTKEY_ENV)
        .or_else(|| non_empty_env_var(COMPOSER_HOTKEY_ALT_ENV));
    composer_hotkey_with_override(config_hotkey, env)
}

fn composer_hotkey_with_override(config_hotkey: &str, env: Option<String>) -> String {
    if let Some(v) = env.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        return v;
    }
    let cfg = config_hotkey.trim();
    if cfg.is_empty() {
        DEFAULT_COMPOSER_HOTKEY.to_owned()
    } else {
        cfg.to_owned()
    }
}

#[derive(Debug, Default)]
struct HotkeyBindings {
    ring: Option<Shortcut>,
    composer: Option<Shortcut>,
    dive: Option<Shortcut>,
}

#[derive(Debug, PartialEq, Eq)]
enum HotkeyDispatch {
    ToggleRing,
    ToggleComposer,
}

fn classify_hotkey_action(
    pressed: &Shortcut,
    ring: Option<&Shortcut>,
    composer: Option<&Shortcut>,
) -> HotkeyDispatch {
    if composer == Some(pressed) && ring != Some(pressed) {
        HotkeyDispatch::ToggleComposer
    } else {
        HotkeyDispatch::ToggleRing
    }
}

#[derive(Debug)]
enum HotkeyFallback {
    TrayOnly { reason: String },
}

fn ring_hotkey_or_tray(shortcut_str: &str) -> Result<Shortcut, HotkeyFallback> {
    match Shortcut::from_str(shortcut_str) {
        Ok(s) => Ok(s),
        Err(e) => Err(HotkeyFallback::TrayOnly {
            reason: format!("could not parse hotkey '{shortcut_str}': {e}"),
        }),
    }
}

/// Char-boundary-safe clip for notification text.
fn clip_notify_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect()
}

fn show_ring_notification(app: &tauri::AppHandle, title: String, body: String) {
    let title = clip_notify_text(&title, 60);
    let body = clip_notify_text(&body, 200);
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        eprintln!("[ring] notification failed: {e}");
    }
}

fn toggle_ring(app: &tauri::AppHandle) {
    let Some(w) = app.get_webview_window(RING_WINDOW_LABEL) else {
        return;
    };
    let visible = w.is_visible().unwrap_or(false);
    let focused = w.is_focused().unwrap_or(false);
    if visible && focused {
        let _ = w.hide();
        eprintln!("[ring] overlay hidden");
    } else {
        ensure_ring_on_screen(app, &w);
        let _ = w.show();
        let _ = w.set_focus();
        eprintln!("[ring] overlay shown");
    }
}

fn focus_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Pick the single webview window that should receive `dive-voice-hotkey`.
/// Never emits to both windows at once (which would trigger 409 voice_capture_active).
fn pick_dive_hotkey_target(
    ring_visible: bool,
    ring_focused: bool,
    main_focused: bool,
) -> &'static str {
    if ring_visible && (ring_focused || !main_focused) {
        RING_WINDOW_LABEL
    } else {
        "main"
    }
}

fn register_dive_hotkey(
    app: &tauri::AppHandle,
    shortcut_str: &str,
    ring_shortcut: Option<Shortcut>,
    composer_shortcut: Option<Shortcut>,
) -> Option<Shortcut> {
    let shortcut = match ring_hotkey_or_tray(shortcut_str) {
        Ok(s) => s,
        Err(HotkeyFallback::TrayOnly { reason }) => {
            eprintln!("[dive] warning: voice hotkey parse failed: {reason}");
            return None;
        }
    };
    if ring_shortcut == Some(shortcut) || composer_shortcut == Some(shortcut) {
        eprintln!(
            "[dive] warning: voice hotkey '{shortcut_str}' matches another hotkey; skipping duplicate registration"
        );
        return None;
    }
    if let Err(e) = app.global_shortcut().register(shortcut) {
        eprintln!("[dive] warning: voice hotkey '{shortcut_str}' failed: {e}");
        None
    } else {
        eprintln!("[dive] voice hotkey registered: {shortcut_str}");
        Some(shortcut)
    }
}

fn register_ring_hotkey(app: &tauri::AppHandle, shortcut_str: &str) -> Option<Shortcut> {
    let shortcut = match ring_hotkey_or_tray(shortcut_str) {
        Ok(s) => s,
        Err(HotkeyFallback::TrayOnly { reason }) => {
            eprintln!("[ring] warning: {reason}; open Ring from the tray");
            show_ring_notification(
                app,
                "Ring hotkey unavailable".to_owned(),
                "Open Ring from the tray icon.".to_owned(),
            );
            return None;
        }
    };
    if let Err(e) = app.global_shortcut().register(shortcut) {
        eprintln!("[ring] warning: hotkey '{shortcut_str}' failed: {e}; open Ring from the tray");
        show_ring_notification(
            app,
            "Ring hotkey unavailable".to_owned(),
            format!("Ring hotkey {shortcut_str} is in use; open Ring from the tray"),
        );
        None
    } else {
        eprintln!("[ring] hotkey registered: {shortcut_str}");
        Some(shortcut)
    }
}

fn register_composer_hotkey(
    app: &tauri::AppHandle,
    shortcut_str: &str,
    ring_shortcut: Option<Shortcut>,
) -> Option<Shortcut> {
    let shortcut = match ring_hotkey_or_tray(shortcut_str) {
        Ok(s) => s,
        Err(HotkeyFallback::TrayOnly { reason }) => {
            eprintln!("[notch] warning: composer hotkey parse failed: {reason}");
            return None;
        }
    };
    if ring_shortcut == Some(shortcut) {
        eprintln!(
            "[notch] warning: composer hotkey '{shortcut_str}' matches ring hotkey; skipping duplicate registration"
        );
        return None;
    }
    if let Err(e) = app.global_shortcut().register(shortcut) {
        eprintln!("[notch] warning: composer hotkey '{shortcut_str}' failed: {e}");
        show_ring_notification(
            app,
            "Notch hotkey unavailable".to_owned(),
            format!("Notch hotkey {shortcut_str} is in use."),
        );
        None
    } else {
        eprintln!("[notch] composer hotkey registered: {shortcut_str}");
        Some(shortcut)
    }
}

#[derive(Debug)]
struct NotchInner {
    enabled: bool,
    monitor_mode: String,
    auto_hide_when_idle: bool,
    expand_for_approvals: bool,
    show_clipboard_chip: bool,
    privacy_breach: bool,
    corner_radius: f64,
    composer_open: bool,
    focusable: bool,
    target_w: f64,
    target_h: f64,
    hidden_for_fullscreen: bool,
    last_work_area: Option<(i32, i32, u32, u32, f64)>,
    poller_active: bool,
    poller_gen: u64,
}

struct NotchController {
    inner: Mutex<NotchInner>,
    poller_wake: Condvar,
    repositioning: AtomicBool,
}

impl NotchController {
    fn from_config(cfg: &RingShellConfig) -> Self {
        Self {
            inner: Mutex::new(NotchInner {
                enabled: cfg.enabled && cfg.notch_enabled,
                monitor_mode: normalize_monitor_mode(&cfg.notch_monitor_mode),
                auto_hide_when_idle: cfg.notch_auto_hide_when_idle,
                expand_for_approvals: cfg.notch_expand_for_approvals,
                show_clipboard_chip: cfg.notch_show_clipboard_chip,
                privacy_breach: cfg.notch_privacy_breach,
                corner_radius: NOTCH_DEFAULT_CORNER_RADIUS,
                composer_open: false,
                focusable: false,
                target_w: NOTCH_DEFAULT_W,
                target_h: NOTCH_DEFAULT_H,
                hidden_for_fullscreen: false,
                last_work_area: None,
                poller_active: false,
                poller_gen: 0,
            }),
            poller_wake: Condvar::new(),
            repositioning: AtomicBool::new(false),
        }
    }

    fn stop_poller(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.poller_active {
                guard.poller_active = false;
                guard.poller_gen = guard.poller_gen.wrapping_add(1);
                self.poller_wake.notify_all();
            }
        }
    }
}

fn normalize_monitor_mode(mode: &str) -> String {
    match mode.trim().to_ascii_lowercase().as_str() {
        "primary" => "primary".to_owned(),
        "cursor" | "active" => "cursor".to_owned(),
        _ => "main".to_owned(),
    }
}

fn notch_auto_hide_enabled(auto_hide_when_idle: bool, privacy_breach: bool) -> bool {
    auto_hide_when_idle && !privacy_breach
}

fn notch_should_show(
    enabled: bool,
    auto_hide_when_idle: bool,
    composer_open: bool,
    privacy_breach: bool,
) -> bool {
    enabled && (composer_open || !notch_auto_hide_enabled(auto_hide_when_idle, privacy_breach))
}

fn notch_can_expand(expand_for_approvals: bool, idle_ms: u64, main_focused: bool) -> bool {
    expand_for_approvals && (idle_ms >= 2_000 || main_focused)
}

fn notch_occludes_header(
    notch_enabled: bool,
    same_monitor: bool,
    main_visible: bool,
    main_minimized: bool,
    main_y_phys: i32,
    work_top_phys: i32,
    scale: f64,
) -> bool {
    notch_enabled
        && same_monitor
        && main_visible
        && !main_minimized
        && (main_y_phys as i64 - work_top_phys as i64) as f64 <= 48.0 * sanitize_scale_factor(scale)
}

fn pick_notch_monitor(app: &tauri::AppHandle, ctrl: &NotchController) -> Option<tauri::Monitor> {
    let mode = ctrl
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .monitor_mode
        .clone();
    match mode.as_str() {
        "primary" => app.primary_monitor().ok().flatten(),
        "cursor" => app
            .cursor_position()
            .ok()
            .zip(app.available_monitors().ok())
            .and_then(|(cursor, monitors)| {
                monitors.into_iter().find(|monitor| {
                    let pos = monitor.position();
                    let size = monitor.size();
                    cursor.x >= pos.x as f64
                        && cursor.x < pos.x as f64 + size.width as f64
                        && cursor.y >= pos.y as f64
                        && cursor.y < pos.y as f64 + size.height as f64
                })
            })
            .or_else(|| {
                app.get_webview_window("main")
                    .and_then(|window| window.current_monitor().ok().flatten())
            }),
        _ => app
            .get_webview_window("main")
            .and_then(|window| window.current_monitor().ok().flatten())
            .or_else(|| {
                app.get_webview_window(NOTCH_WINDOW_LABEL)
                    .and_then(|window| window.current_monitor().ok().flatten())
            })
            .or_else(|| app.primary_monitor().ok().flatten()),
    }
}

fn same_monitor(left: &tauri::Monitor, right: &tauri::Monitor) -> bool {
    (left.position() == right.position() && left.size() == right.size())
        || (left.name().is_some() && left.name() == right.name() && left.size() == right.size())
}

fn compute_notch_header_clearance(app: &tauri::AppHandle, ctrl: &NotchController) -> bool {
    let Some(main) = app.get_webview_window("main") else {
        return false;
    };
    let Some(main_monitor) = main.current_monitor().ok().flatten() else {
        return false;
    };
    let Some(notch_monitor) = pick_notch_monitor(app, ctrl) else {
        return false;
    };
    let Ok(main_pos) = main.outer_position() else {
        return false;
    };
    let (work_top, scale) = {
        let work_area = main_monitor.work_area();
        let scale = sanitize_scale_factor(main_monitor.scale_factor());
        let top = if work_area.size.height > 0 {
            work_area.position.y
        } else {
            main_monitor.position().y
        };
        (top, scale)
    };
    let notch_enabled = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner()).enabled;
    notch_occludes_header(
        notch_enabled,
        same_monitor(&main_monitor, &notch_monitor),
        main.is_visible().unwrap_or(false),
        main.is_minimized().unwrap_or(true),
        main_pos.y,
        work_top,
        scale,
    )
}

fn emit_notch_header_clearance(app: &tauri::AppHandle, ctrl: &NotchController) {
    if let Some(main) = app.get_webview_window("main") {
        let compact_search = compute_notch_header_clearance(app, ctrl);
        let _ = main.emit(
            "notch-header-clearance",
            serde_json::json!({"compactSearch": compact_search}),
        );
    }
}

fn monitor_work_area_for_notch(
    app: &tauri::AppHandle,
    ctrl: &NotchController,
) -> (i32, i32, u32, u32, f64) {
    let (mode, cached) = {
        let g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.monitor_mode.clone(), g.last_work_area)
    };

    let resolved = match mode.as_str() {
        "primary" => app
            .primary_monitor()
            .ok()
            .flatten()
            .map(|m| monitor_work_area_or_bounds(&m)),
        "cursor" => {
            let mut found = None;
            if let Ok(c) = app.cursor_position() {
                for m in app.available_monitors().unwrap_or_default() {
                    let p = m.position();
                    let s = m.size();
                    let (mx, my, mw, mh) =
                        (p.x as f64, p.y as f64, s.width as f64, s.height as f64);
                    if c.x >= mx && c.x < mx + mw && c.y >= my && c.y < my + mh {
                        found = Some(monitor_work_area_or_bounds(&m));
                        break;
                    }
                }
            }
            found.or_else(|| {
                app.get_webview_window("main")
                    .filter(|m| {
                        !m.is_minimized().unwrap_or(false) && m.is_visible().unwrap_or(false)
                    })
                    .and_then(|m| m.current_monitor().ok().flatten())
                    .map(|m| monitor_work_area_or_bounds(&m))
            })
        }
        _ => app
            .get_webview_window("main")
            .filter(|m| !m.is_minimized().unwrap_or(false) && m.is_visible().unwrap_or(false))
            .and_then(|m| m.current_monitor().ok().flatten())
            .map(|m| monitor_work_area_or_bounds(&m))
            .or(cached),
    };

    let wa = resolved
        .or_else(|| {
            app.get_webview_window(NOTCH_WINDOW_LABEL)
                .and_then(|w| w.current_monitor().ok().flatten())
                .map(|m| monitor_work_area_or_bounds(&m))
        })
        .or_else(|| {
            app.primary_monitor()
                .ok()
                .flatten()
                .map(|m| monitor_work_area_or_bounds(&m))
        })
        .unwrap_or((0, 0, 1920, 1080, 1.0));

    if let Ok(mut g) = ctrl.inner.lock() {
        g.last_work_area = Some(wa);
    }
    wa
}

fn pick_notch_rect(
    app: &tauri::AppHandle,
    ctrl: &NotchController,
    target_w: f64,
    target_h: f64,
) -> RingWindowRect {
    let (wx, wy, ww, wh, scale) = monitor_work_area_for_notch(app, ctrl);
    notch_rect_for_monitor(wx, wy, ww, wh, scale, target_w, target_h)
}

fn apply_notch_rect(
    window: &tauri::WebviewWindow,
    ctrl: &NotchController,
    rect: RingWindowRect,
    grow_first: bool,
) {
    if ctrl
        .repositioning
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let needs_pos = match window.outer_position() {
        Ok(pos) => (pos.x - rect.physical_x).abs() > 1 || (pos.y - rect.physical_y).abs() > 1,
        Err(_) => true,
    };
    if grow_first {
        let _ = window.set_size(tauri::LogicalSize::new(rect.logical_w, rect.logical_h));
        if needs_pos {
            let _ = window.set_position(tauri::PhysicalPosition::new(
                rect.physical_x,
                rect.physical_y,
            ));
        }
    } else {
        if needs_pos {
            let _ = window.set_position(tauri::PhysicalPosition::new(
                rect.physical_x,
                rect.physical_y,
            ));
        }
        let _ = window.set_size(tauri::LogicalSize::new(rect.logical_w, rect.logical_h));
    }
    let _ = apply_notch_backdrop(window);
    apply_notch_region(window, ctrl, rect.logical_w, rect.logical_h);
    ctrl.repositioning.store(false, Ordering::SeqCst);
}

fn notch_acrylic_opt_in() -> bool {
    std::env::var("MAOS_NOTCH_ACRYLIC").ok().as_deref() == Some("1")
}

fn apply_notch_region(
    window: &tauri::WebviewWindow,
    ctrl: &NotchController,
    logical_w: f64,
    logical_h: f64,
) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        // Always clip to the rounded native region on Windows so transparent
        // WebView2 never reveals Win11's white top non-client corners behind the pill.
        let scale = sanitize_scale_factor(window.scale_factor().unwrap_or(1.0));
        let radius = ctrl
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .corner_radius;
        win_platform::apply_rounded_window_region(
            hwnd.0 as isize,
            (logical_w * scale).round() as i32,
            (logical_h * scale).round() as i32,
            (radius * scale).round() as i32,
        );
    }
    #[cfg(not(windows))]
    let _ = (window, ctrl, logical_w, logical_h);
}

fn sync_notch_window_presentation(
    window: &tauri::WebviewWindow,
    ctrl: &NotchController,
    focusable: bool,
    show_window: Option<bool>,
) {
    let (tw, th) = {
        let state = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        (state.target_w, state.target_h)
    };
    if focusable {
        let _ = window.set_ignore_cursor_events(false);
    }
    let _ = window.set_focusable(focusable);
    match show_window {
        Some(true) => {
            let _ = window.show();
        }
        Some(false) => {
            let _ = window.hide();
        }
        None => {}
    }
    let _ = apply_notch_backdrop(window);
    apply_notch_region(window, ctrl, tw, th);
    if focusable && show_window == Some(true) {
        let _ = window.set_focus();
    }
}

fn start_fullscreen_poller(app: &tauri::AppHandle, ctrl: &Arc<NotchController>) {
    let my_gen = {
        let mut g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.poller_active {
            return;
        }
        g.poller_active = true;
        g.poller_gen = g.poller_gen.wrapping_add(1);
        g.poller_gen
    };

    let app_handle = app.clone();
    let ctrl_ref = Arc::clone(ctrl);
    thread::spawn(move || loop {
        {
            let g = ctrl_ref.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !g.poller_active || g.poller_gen != my_gen {
                break;
            }
            let (g, _) = ctrl_ref
                .poller_wake
                .wait_timeout(g, NOTCH_FULLSCREEN_POLL_INTERVAL)
                .unwrap_or_else(|e| e.into_inner());
            if !g.poller_active || g.poller_gen != my_gen {
                break;
            }
        }

        let visible = app_handle
            .get_webview_window(NOTCH_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        if !visible {
            let mut g = ctrl_ref.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.poller_gen == my_gen {
                g.poller_active = false;
            }
            break;
        }

        let composer_open = ctrl_ref
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composer_open;
        if !composer_open && win_platform::is_foreground_fullscreen() {
            eprintln!("[notch] fullscreen foreground detected; hiding notch and stopping poller");
            hide_notch_window(&app_handle, &ctrl_ref, true);
            break;
        }
    });
}

fn show_notch_window(app: &tauri::AppHandle, ctrl: &Arc<NotchController>, grow_first: bool) {
    let Some(w) = app.get_webview_window(NOTCH_WINDOW_LABEL) else {
        return;
    };
    let (tw, th, focusable) = {
        let mut g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.hidden_for_fullscreen = false;
        (g.target_w, g.target_h, g.focusable)
    };
    let rect = pick_notch_rect(app, ctrl, tw, th);
    apply_notch_rect(&w, ctrl, rect, grow_first);
    sync_notch_window_presentation(&w, ctrl, focusable, Some(true));
    start_fullscreen_poller(app, ctrl);
}

fn hide_notch_window(app: &tauri::AppHandle, ctrl: &Arc<NotchController>, for_fullscreen: bool) {
    {
        let mut g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.enabled && g.privacy_breach && !for_fullscreen {
            return;
        }
        g.composer_open = false;
        g.focusable = false;
        g.hidden_for_fullscreen = for_fullscreen;
        if g.poller_active {
            g.poller_active = false;
            g.poller_gen = g.poller_gen.wrapping_add(1);
            ctrl.poller_wake.notify_all();
        }
    }
    if let Some(w) = app.get_webview_window(NOTCH_WINDOW_LABEL) {
        sync_notch_window_presentation(&w, ctrl, false, Some(false));
    }
}

fn recenter_notch(app: &tauri::AppHandle, ctrl: &Arc<NotchController>) {
    if ctrl.repositioning.load(Ordering::SeqCst) {
        return;
    }
    let Some(w) = app.get_webview_window(NOTCH_WINDOW_LABEL) else {
        return;
    };
    let visible = w.is_visible().unwrap_or(false);
    let (tw, th) = {
        let g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.target_w, g.target_h)
    };
    let rect = pick_notch_rect(app, ctrl, tw, th);
    if !visible {
        let _ = apply_notch_backdrop(&w);
        apply_notch_region(&w, ctrl, rect.logical_w, rect.logical_h);
        return;
    }
    let needs_pos = match w.outer_position() {
        Ok(pos) => (pos.x - rect.physical_x).abs() > 1 || (pos.y - rect.physical_y).abs() > 1,
        Err(_) => true,
    };
    if needs_pos {
        apply_notch_rect(&w, ctrl, rect, false);
    } else {
        let _ = apply_notch_backdrop(&w);
        apply_notch_region(&w, ctrl, rect.logical_w, rect.logical_h);
    }
}

fn next_composer_open_state(composer_open: bool, window_visible: bool) -> bool {
    !(composer_open && window_visible)
}

fn toggle_notch_composer(app: &tauri::AppHandle) {
    let Some(ctrl) = app.try_state::<Arc<NotchController>>() else {
        return;
    };
    let ctrl = Arc::clone(&*ctrl);
    let Some(w) = app.get_webview_window(NOTCH_WINDOW_LABEL) else {
        return;
    };
    let currently_visible = w.is_visible().unwrap_or(false);

    let (enabled, auto_hide, privacy_breach, next_open) = {
        let mut g = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.enabled {
            return;
        }
        let open = next_composer_open_state(g.composer_open, currently_visible);
        g.composer_open = open;
        g.focusable = open;
        (g.enabled, g.auto_hide_when_idle, g.privacy_breach, open)
    };
    if !enabled {
        return;
    }

    if next_open {
        // Explicit hotkey always reveals the Hub, even if another window appears fullscreen.
        show_notch_window(app, &ctrl, true);
        let _ = w.emit("notch-toggle-composer", true);
        eprintln!("[notch] composer opened");
    } else {
        let _ = w.emit("notch-toggle-composer", false);
        if notch_auto_hide_enabled(auto_hide, privacy_breach) {
            hide_notch_window(app, &ctrl, false);
        } else {
            sync_notch_window_presentation(&w, &ctrl, false, None);
        }
        eprintln!("[notch] composer closed");
    }
}

fn apply_notch_backdrop(window: &tauri::WebviewWindow) -> serde_json::Value {
    use tauri::window::Color;

    let transparency_enabled = win_platform::is_transparency_enabled();
    let acrylic_opt_in = notch_acrylic_opt_in();
    #[cfg(windows)]
    let mode = window
        .hwnd()
        .ok()
        .map(|hwnd| {
            win_platform::apply_notch_native_backdrop(
                hwnd.0 as isize,
                transparency_enabled,
                acrylic_opt_in,
            )
        })
        .unwrap_or(win_platform::NotchBackdropMode::Solid);
    #[cfg(not(windows))]
    let mode = {
        let _ = (transparency_enabled, acrylic_opt_in);
        win_platform::NotchBackdropMode::Solid
    };

    let _ = window.set_effects(None::<tauri::utils::config::WindowEffectsConfig>);
    // Keep WebView2 transparent; the page paints the solid fallback inside SetWindowRgn.
    let _ = window.set_background_color(Some(Color(0, 0, 0, 0)));
    serde_json::json!({
        "acrylic": mode == win_platform::NotchBackdropMode::Acrylic,
        "mode": if mode == win_platform::NotchBackdropMode::Acrylic { "acrylic" } else { "solid" },
        "transparencyEnabled": transparency_enabled,
    })
}

fn build_notch_window(
    app: &tauri::AppHandle,
    url: WebviewUrl,
    transparent: bool,
    ctrl: &Arc<NotchController>,
) -> tauri::Result<()> {
    let rect = pick_notch_rect(app, ctrl, NOTCH_DEFAULT_W, NOTCH_DEFAULT_H);
    let notch_builder = WebviewWindowBuilder::new(app, NOTCH_WINDOW_LABEL, url)
        .title("Notch")
        .inner_size(rect.logical_w, rect.logical_h)
        .decorations(false)
        .transparent(transparent)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .visible(false)
        .visible_on_all_workspaces(true)
        .focusable(false)
        .position(rect.logical_x, rect.logical_y);
    #[cfg(windows)]
    let notch_builder =
        notch_builder.additional_browser_args("--disable-features=msSmartScreenProtection");
    let window = notch_builder.build()?;
    apply_notch_rect(&window, ctrl, rect, true);

    let app_handle = app.clone();
    let ctrl_ref = Arc::clone(ctrl);
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide_notch_window(&app_handle, &ctrl_ref, false);
        }
        tauri::WindowEvent::Moved(_)
        | tauri::WindowEvent::Resized(_)
        | tauri::WindowEvent::ScaleFactorChanged { .. } => {
            recenter_notch(&app_handle, &ctrl_ref);
        }
        tauri::WindowEvent::ThemeChanged(_) => {
            recenter_notch(&app_handle, &ctrl_ref);
        }
        _ => {}
    });
    Ok(())
}

fn build_ring_window(
    app: &tauri::AppHandle,
    url: WebviewUrl,
    transparent: bool,
) -> tauri::Result<()> {
    let rect = pick_ring_rect(app);
    let ring_builder = WebviewWindowBuilder::new(app, RING_WINDOW_LABEL, url)
        .title("Ring")
        .inner_size(rect.logical_w, rect.logical_h)
        .min_inner_size(
            RING_WINDOW_MIN_W.min(rect.logical_w),
            RING_WINDOW_MIN_H.min(rect.logical_h),
        )
        .decorations(false)
        .transparent(transparent)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .maximizable(false)
        .resizable(true)
        .visible(false)
        .visible_on_all_workspaces(true)
        .position(rect.logical_x, rect.logical_y);
    // WebView2: no SmartScreen phone-home from the shell (C5-15).
    #[cfg(windows)]
    let ring_builder =
        ring_builder.additional_browser_args("--disable-features=msSmartScreenProtection");
    let window = ring_builder.build()?;
    let _ = window.set_size(tauri::LogicalSize::new(rect.logical_w, rect.logical_h));
    let _ = window.set_position(tauri::PhysicalPosition::new(
        rect.physical_x,
        rect.physical_y,
    ));
    let handle = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = handle.hide();
        }
    });
    Ok(())
}

fn build_ring_tray(app: &tauri::AppHandle) {
    let Some(icon) = app.default_window_icon().cloned() else {
        eprintln!("[ring] warning: no app icon available; tray icon skipped");
        return;
    };
    let menu = (|| -> tauri::Result<Menu<tauri::Wry>> {
        let menu = Menu::new(app)?;
        menu.append(&MenuItem::with_id(
            app,
            "open_ring",
            "Open Ring",
            true,
            None::<&str>,
        )?)?;
        menu.append(&MenuItem::with_id(
            app,
            "open_main",
            "Open MAOS Sovereign",
            true,
            None::<&str>,
        )?)?;
        menu.append(&MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?)?;
        Ok(menu)
    })();
    let menu = match menu {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[ring] warning: tray menu failed: {e}");
            return;
        }
    };
    if let Err(e) = TrayIconBuilder::new()
        .icon(icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open_ring" => toggle_ring(app),
            "open_main" => focus_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            } = event
            {
                toggle_ring(tray.app_handle());
            }
        })
        .build(app)
    {
        eprintln!("[ring] warning: tray icon failed: {e}");
        return;
    }
    eprintln!("[ring] tray icon created");
}

#[tauri::command]
fn ring_hide(app: tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(RING_WINDOW_LABEL) {
        let _ = w.hide();
    }
}

/// A daemon run id is `[A-Za-z0-9_]+` (`rr_...`); anything else (quotes,
/// spaces, JS) falls back to the plain Ring view (L-02).
fn ring_expand_hash(run_id: Option<&str>) -> String {
    match run_id {
        Some(id) if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
            format!("#/ring/{id}")
        }
        _ => "#/ring".to_owned(),
    }
}

/// JS assignment for the expand deep link, built from a JSON-serialised
/// string so no run_id can break out of the literal.
fn ring_expand_js(run_id: Option<&str>) -> String {
    let hash = ring_expand_hash(run_id);
    let lit = serde_json::to_string(&hash).unwrap_or_else(|_| "\"#/ring\"".to_owned());
    format!("location.hash = {lit}")
}

#[tauri::command]
fn ring_expand(app: tauri::AppHandle, run_id: Option<String>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
        let _ = w.eval(ring_expand_js(run_id.as_deref()));
    }
}

#[tauri::command]
fn ring_notify(app: tauri::AppHandle, title: String, body: String) {
    show_ring_notification(&app, title, body);
}

#[tauri::command]
fn ring_set_overlay_expanded(app: tauri::AppHandle, expanded: bool) {
    if let Some(w) = app.get_webview_window(RING_WINDOW_LABEL) {
        let (tw, th) = if expanded {
            (RING_WINDOW_EXPANDED_W, RING_WINDOW_EXPANDED_H)
        } else {
            (RING_WINDOW_W, RING_WINDOW_H)
        };
        let rect = pick_ring_rect_sized(&app, tw, th);
        let _ = w.set_size(tauri::LogicalSize::new(rect.logical_w, rect.logical_h));
        let _ = w.set_position(tauri::PhysicalPosition::new(
            rect.physical_x,
            rect.physical_y,
        ));
    }
}

#[cfg(any(windows, test))]
fn parse_picker_stdout(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Native COM interop for the modern Windows common-item dialog
/// (`IFileOpenDialog`). Shared by the folder and file pickers so both render
/// the modern Explorer dialog — never the legacy SHBrowseForFolder tree.
#[cfg(windows)]
fn picker_com_interop_cs() -> &'static str {
    r#"
using System;
using System.Runtime.InteropServices;

[ComImport, Guid("DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7")]
public class FileOpenDialog
{
}

[ComImport, Guid("D57C7288-D4AD-4768-BE02-9D969532D960"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IFileOpenDialog
{
    [PreserveSig] int Show(IntPtr hwndOwner);
    void SetFileTypes(uint cFileTypes, IntPtr rgFilterSpec);
    void SetFileTypeIndex(uint iFileType);
    void GetFileType(out uint piFileType);
    void Advise(IntPtr pfde, out uint pdwCookie);
    void Unadvise(uint dwCookie);
    void SetOptions(uint fos);
    void GetOptions(out uint pfos);
    void SetDefaultFolder([MarshalAs(UnmanagedType.Interface)] object psi);
    void SetFolder([MarshalAs(UnmanagedType.Interface)] object psi);
    void GetFolder([MarshalAs(UnmanagedType.Interface)] out object ppsi);
    void GetCurrentSelection([MarshalAs(UnmanagedType.Interface)] out object ppsi);
    void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string pszName);
    void GetFileName([MarshalAs(UnmanagedType.LPWStr)] out string pszName);
    void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string pszTitle);
    void SetOkButtonLabel([MarshalAs(UnmanagedType.LPWStr)] string pszText);
    void SetFileNameLabel([MarshalAs(UnmanagedType.LPWStr)] string pszLabel);
    void GetResult([MarshalAs(UnmanagedType.Interface)] out object ppsi);
    void AddPlace([MarshalAs(UnmanagedType.Interface)] object psi, int fdap);
    void SetDefaultExtension([MarshalAs(UnmanagedType.LPWStr)] string pszDefaultExtension);
    void Close(int hr);
    void SetClientGuid(ref Guid guid);
    void ClearClientData();
    void SetFilter(IntPtr pFilter);
    void GetResults([MarshalAs(UnmanagedType.Interface)] out object ppenum);
    void GetSelectedItems([MarshalAs(UnmanagedType.Interface)] out object ppsai);
}

[ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IShellItem
{
    void BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, out IntPtr ppv);
    void GetParent([MarshalAs(UnmanagedType.Interface)] out object ppsi);
    [PreserveSig] int GetDisplayName(uint sigdnName, [MarshalAs(UnmanagedType.LPWStr)] out string ppszName);
    void GetAttributes(uint sfgaoMask, out uint psfgaoAttribs);
    void Compare([MarshalAs(UnmanagedType.Interface)] object psi, uint hint, out int piOrder);
}

public static class Picker
{
    private const uint SIGDN_FILESYSPATH = 0x80058000;
    private const uint FOS_PICKFOLDERS = 0x20;
    private const uint FOS_FORCEFILESYSTEM = 0x40;

    public static string ShowFolder()
    {
        return Show(true);
    }

    public static string ShowFile()
    {
        return Show(false);
    }

    private static string Show(bool folders)
    {
        try
        {
            var dlg = (IFileOpenDialog)new FileOpenDialog();
            uint cur;
            dlg.GetOptions(out cur);
            dlg.SetOptions(cur | (folders ? FOS_PICKFOLDERS : 0) | FOS_FORCEFILESYSTEM);
            if (dlg.Show(IntPtr.Zero) != 0)
                return null;
            object item;
            dlg.GetResult(out item);
            var shell = (IShellItem)item;
            string path;
            shell.GetDisplayName(SIGDN_FILESYSPATH, out path);
            return path;
        }
        catch
        {
            return null;
        }
    }
}
"#
}

/// Modern Explorer picker for folders (`[Picker]::ShowFolder`, FOS_PICKFOLDERS)
/// and files (`[Picker]::ShowFile`, no extra flags): inline C# `Add-Type` COM
/// interop over PowerShell STA. Zero legacy `SHBrowseForFolder` surface.
#[cfg(windows)]
fn ps_picker_script(folder: bool) -> String {
    let open = if folder {
        "[Picker]::ShowFolder()"
    } else {
        "[Picker]::ShowFile()"
    };
    format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Add-Type -TypeDefinition @\"\n{cs}\n\"@; $p = {open}; if ($p) {{ [Console]::Out.WriteLine($p) }}",
        cs = picker_com_interop_cs(),
        open = open,
    )
}

fn run_ps_picker(folder: bool) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                ps_picker_script(folder).as_str(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("failed to launch picker: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(if err.is_empty() {
                format!("picker exited with status {}", output.status)
            } else {
                format!("picker failed: {err}")
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_picker_stdout(&stdout))
    }
    #[cfg(not(windows))]
    {
        let _ = folder;
        Err("native PowerShell picker is only supported on Windows".to_owned())
    }
}

#[tauri::command]
async fn code_pick_folder() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| run_ps_picker(true))
        .await
        .map_err(|e| format!("folder picker join error: {e}"))?
}

#[tauri::command]
async fn code_pick_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| run_ps_picker(false))
        .await
        .map_err(|e| format!("file picker join error: {e}"))?
}

/// Resolve `path` strictly inside the canonical workspace root for Explorer
/// reveal. The path must exist; the result is the canonical absolute path.
/// Returns an error for empty input, missing paths, the root itself, and any
/// target that escapes the workspace root.
fn resolve_reveal_target(path: &str, workspace_root: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".to_owned());
    }
    let canon_root = fs::canonicalize(workspace_root.trim())
        .map_err(|e| format!("workspace root is not accessible: {e}"))?;
    if !canon_root.is_dir() {
        return Err("workspace root is not a directory".to_owned());
    }
    let candidate = Path::new(trimmed);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        canon_root.join(candidate)
    };
    let canon = fs::canonicalize(&joined).map_err(|e| format!("path is not accessible: {e}"))?;
    if !canon.starts_with(&canon_root) {
        return Err("path escapes the workspace root".to_owned());
    }
    if canon == canon_root {
        return Err("cannot reveal the workspace root itself".to_owned());
    }
    Ok(canon)
}

#[tauri::command]
fn code_reveal_path(path: String, workspace_root: String) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = (&path, &workspace_root);
        return Err("code reveal is only supported on Windows".to_owned());
    }
    #[cfg(windows)]
    {
        let target = resolve_reveal_target(&path, &workspace_root)?;
        let display = target.display().to_string();
        let clean = display.strip_prefix(r"\\?\").unwrap_or(&display);
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", clean))
            .spawn()
            .map_err(|e| format!("failed to launch explorer: {e}"))?;
        Ok(())
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn notch_set_state(
    app: tauri::AppHandle,
    ctrl: tauri::State<'_, Arc<NotchController>>,
    state_w: f64,
    state_h: f64,
    focus: bool,
    grow_first: bool,
    corner_radius: Option<f64>,
    privacy_breach: Option<bool>,
) -> Result<(), String> {
    let ctrl_arc = Arc::clone(&*ctrl);
    if !state_w.is_finite() || !state_h.is_finite() || state_w <= 0.0 || state_h <= 0.0 {
        hide_notch_window(&app, &ctrl_arc, false);
        return Ok(());
    }
    let enabled = {
        let mut g = ctrl_arc.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.target_w = state_w;
        g.target_h = state_h;
        if let Some(radius) = corner_radius.filter(|value| value.is_finite() && *value >= 0.0) {
            g.corner_radius = radius;
        }
        if let Some(breach) = privacy_breach {
            g.privacy_breach = breach;
        }
        g.focusable = focus;
        g.composer_open = focus;
        g.enabled
    };
    let fullscreen = !focus && win_platform::is_foreground_fullscreen();
    if !enabled || fullscreen {
        hide_notch_window(&app, &ctrl_arc, fullscreen);
        return Ok(());
    }
    show_notch_window(&app, &ctrl_arc, grow_first);
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn notch_set_config(
    app: tauri::AppHandle,
    ctrl: tauri::State<'_, Arc<NotchController>>,
    enabled: bool,
    monitor_mode: String,
    auto_hide_when_idle: bool,
    hotkey: Option<String>,
    expand_for_approvals: Option<bool>,
    show_clipboard_chip: Option<bool>,
    privacy_breach: Option<bool>,
) -> Result<(), String> {
    let ctrl_arc = Arc::clone(&*ctrl);
    let should_show = {
        let mut g = ctrl_arc.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.enabled = enabled;
        g.monitor_mode = normalize_monitor_mode(&monitor_mode);
        g.auto_hide_when_idle = auto_hide_when_idle;
        if let Some(value) = expand_for_approvals {
            g.expand_for_approvals = value;
        }
        if let Some(value) = show_clipboard_chip {
            g.show_clipboard_chip = value;
        }
        if let Some(value) = privacy_breach {
            g.privacy_breach = value;
        }
        notch_should_show(
            enabled,
            auto_hide_when_idle,
            g.composer_open,
            g.privacy_breach,
        )
    };

    if let Some(hotkey) = hotkey {
        update_composer_hotkey(&app, &composer_hotkey_with_override(&hotkey, None));
    }
    emit_notch_header_clearance(&app, &ctrl_arc);

    if !should_show {
        hide_notch_window(&app, &ctrl_arc, false);
        return Ok(());
    }
    if win_platform::is_foreground_fullscreen() {
        hide_notch_window(&app, &ctrl_arc, true);
        return Ok(());
    }

    show_notch_window(&app, &ctrl_arc, false);
    Ok(())
}

#[tauri::command]
fn notch_header_clearance(
    app: tauri::AppHandle,
    ctrl: tauri::State<'_, Arc<NotchController>>,
) -> bool {
    compute_notch_header_clearance(&app, ctrl.inner())
}

fn update_composer_hotkey(app: &tauri::AppHandle, hotkey: &str) {
    let Some(bindings) = app.try_state::<Mutex<HotkeyBindings>>() else {
        return;
    };
    let Ok(mut bindings) = bindings.lock() else {
        return;
    };
    let previous = bindings.composer;
    if ring_hotkey_or_tray(hotkey)
        .ok()
        .is_some_and(|requested| Some(requested) == previous)
    {
        return;
    }
    if let Some(old) = previous.as_ref() {
        let _ = app.global_shortcut().unregister(*old);
    }
    let next = register_composer_hotkey(app, hotkey, bindings.ring);
    if next.is_some() {
        bindings.composer = next;
    } else {
        if let Some(old) = previous.as_ref() {
            let _ = app.global_shortcut().register(*old);
        }
        bindings.composer = previous;
    }
}

#[tauri::command]
fn notch_set_ignore_cursor(app: tauri::AppHandle, ignore: bool) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(NOTCH_WINDOW_LABEL) {
        w.set_ignore_cursor_events(ignore)
            .map_err(|e| format!("set_ignore_cursor_events failed: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
fn notch_toggle_composer(app: tauri::AppHandle) -> Result<(), String> {
    toggle_notch_composer(&app);
    Ok(())
}

#[tauri::command]
fn notch_can_auto_expand(
    app: tauri::AppHandle,
    ctrl: tauri::State<'_, Arc<NotchController>>,
) -> bool {
    let can_expand = ctrl
        .inner
        .lock()
        .map(|g| g.expand_for_approvals)
        .unwrap_or(false);
    notch_can_expand(
        can_expand,
        win_platform::user_idle_ms(),
        app.get_webview_window("main")
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false),
    )
}

#[tauri::command]
fn notch_read_clipboard(ctrl: tauri::State<'_, Arc<NotchController>>) -> Option<String> {
    if !ctrl
        .inner
        .lock()
        .map(|g| g.show_clipboard_chip)
        .unwrap_or(false)
    {
        return None;
    }
    win_platform::read_clipboard_text()
}

#[tauri::command]
fn notch_backdrop_status(app: tauri::AppHandle) -> serde_json::Value {
    app.get_webview_window(NOTCH_WINDOW_LABEL)
        .map(|window| apply_notch_backdrop(&window))
        .unwrap_or_else(|| {
            serde_json::json!({
                "acrylic": false,
                "mode": "solid",
                "transparencyEnabled": win_platform::is_transparency_enabled(),
            })
        })
}

#[tauri::command]
fn notch_open_main(app: tauri::AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window is unavailable".to_owned())?;
    let _ = window.unminimize();
    window
        .show()
        .map_err(|e| format!("show main window: {e}"))?;
    window
        .set_focus()
        .map_err(|e| format!("focus main window: {e}"))
}

#[tauri::command]
async fn notch_start_artifact_drag(
    app: tauri::AppHandle,
    artifact_id: String,
) -> Result<String, String> {
    let window = app
        .get_webview_window(NOTCH_WINDOW_LABEL)
        .ok_or_else(|| "notch window is unavailable".to_owned())?;
    #[cfg(windows)]
    let hwnd = window
        .hwnd()
        .map_err(|e| format!("get notch window handle: {e}"))?
        .0 as isize;
    #[cfg(not(windows))]
    let hwnd = 0isize;
    let data_dir = desktop_data_dir();
    let path = resolve_confined_artifact_path(&data_dir, &artifact_id, "local:admin", true)
        .map_err(|e| {
            eprintln!("[notch] artifact drag rejected for '{artifact_id}': {e}");
            e
        })?;
    // SHDoDragDrop must run on the window's owning Win32 UI thread so it shares
    // the mouse input/capture queue; await the outcome asynchronously.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let res = win_platform::start_artifact_file_drag(hwnd, &path);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("failed to dispatch artifact drag to UI thread: {e}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        rx.recv()
            .unwrap_or_else(|_| Err("artifact drag did not complete".to_owned()))
    })
    .await
    .map_err(|e| format!("artifact drag task failed: {e}"))?
    .map_err(|e| {
        eprintln!("[notch] artifact drag failed: {e}");
        e
    })
}

fn main() {
    let daemon_addr = std::env::var("MAOS_DAEMON_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_owned());
    let child_handle: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let child_for_setup = Arc::clone(&child_handle);
    let child_for_exit = Arc::clone(&child_handle);

    // Daemon spawn, URL and Ring config resolve before the builder so that a
    // Ring-off daemon yields byte-identical behaviour (no plugins at all).
    let (spawned, spawned_url) = spawn_daemon_if_needed(&daemon_addr);
    // Prefer the token/address the daemon itself printed on spawn (L-04);
    // the on-disk token file is only a fallback.
    let token = spawned_url
        .as_deref()
        .and_then(token_from_url)
        .or_else(find_daemon_token)
        .unwrap_or_default();
    let ring_addr = spawned_url
        .as_deref()
        .and_then(addr_from_url)
        .unwrap_or_else(|| daemon_addr.clone());
    let ring = ring_shell_config(&ring_addr, &token);
    let target = resolve_target_url(&daemon_addr, spawned_url.as_deref());

    let notch_ctrl = Arc::new(NotchController::from_config(&ring));
    let notch_for_setup = Arc::clone(&notch_ctrl);
    let notch_for_exit = Arc::clone(&notch_ctrl);

    let mut builder = tauri::Builder::default()
        .manage(notch_ctrl)
        .manage(Mutex::new(HotkeyBindings::default()));
    if ring.enabled {
        builder = builder
            .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
                match second_instance_action(&args) {
                    SecondInstanceAction::ToggleRing => toggle_ring(app),
                    SecondInstanceAction::FocusMain => focus_main(app),
                }
            }))
            .plugin(
                tauri_plugin_global_shortcut::Builder::new()
                    .with_handler(|app, shortcut, event| {
                        let bindings = app
                            .try_state::<Mutex<HotkeyBindings>>()
                            .and_then(|m| m.lock().ok().map(|b| (b.ring, b.composer, b.dive)));
                        if let Some((_, _, Some(dive))) = bindings {
                            if *shortcut == dive {
                                let payload = match event.state {
                                    ShortcutState::Pressed => "pressed",
                                    ShortcutState::Released => "released",
                                };
                                let ring_win = app.get_webview_window(RING_WINDOW_LABEL);
                                let main_win = app.get_webview_window("main");
                                let ring_visible = ring_win
                                    .as_ref()
                                    .and_then(|w| w.is_visible().ok())
                                    .unwrap_or(false);
                                let ring_focused = ring_win
                                    .as_ref()
                                    .and_then(|w| w.is_focused().ok())
                                    .unwrap_or(false);
                                let main_focused = main_win
                                    .as_ref()
                                    .and_then(|w| w.is_focused().ok())
                                    .unwrap_or(false);
                                let target_label = pick_dive_hotkey_target(
                                    ring_visible,
                                    ring_focused,
                                    main_focused,
                                );
                                if let Some(w) = app.get_webview_window(target_label) {
                                    let _ = w.emit("dive-voice-hotkey", payload);
                                }
                                return;
                            }
                        }
                        if event.state == ShortcutState::Pressed {
                            let dispatch = bindings
                                .map(|(r, c, _)| {
                                    classify_hotkey_action(shortcut, r.as_ref(), c.as_ref())
                                })
                                .unwrap_or(HotkeyDispatch::ToggleRing);
                            match dispatch {
                                HotkeyDispatch::ToggleRing => toggle_ring(app),
                                HotkeyDispatch::ToggleComposer => toggle_notch_composer(app),
                            }
                        }
                    })
                    .build(),
            )
            .plugin(tauri_plugin_notification::init());
    }
    let app = builder
        .setup(move |app| {
            if let Ok(mut guard) = child_for_setup.lock() {
                *guard = spawned;
            }
            let main_builder = WebviewWindowBuilder::new(app, "main", target)
                .title("MAOS Sovereign")
                .decorations(MAIN_WINDOW_DECORATIONS)
                .inner_size(1280.0, 840.0)
                .min_inner_size(960.0, 640.0);
            // WebView2: no SmartScreen phone-home from the shell (C5-15).
            #[cfg(windows)]
            let main_builder =
                main_builder.additional_browser_args("--disable-features=msSmartScreenProtection");
            let main_window = main_builder.build()?;
            if ring.enabled {
                // Closing "main" hides it while Ring runs (C3-27); destroying
                // it would strand the tray/hotkey with no window to show.
                let main_handle = main_window.clone();
                let main_app = app.app_handle().clone();
                let main_notch = Arc::clone(&notch_for_setup);
                main_window.on_window_event(move |event| match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = main_handle.hide();
                    }
                    tauri::WindowEvent::Moved(_)
                    | tauri::WindowEvent::Resized(_)
                    | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                        emit_notch_header_clearance(&main_app, &main_notch);
                        if !main_handle.is_minimized().unwrap_or(false)
                            && main_handle.is_visible().unwrap_or(false)
                        {
                            recenter_notch(&main_app, &main_notch);
                        }
                    }
                    tauri::WindowEvent::Focused(true) => {
                        emit_notch_header_clearance(&main_app, &main_notch);
                        let should_restore = {
                            let g = main_notch.inner.lock().unwrap_or_else(|e| e.into_inner());
                            g.hidden_for_fullscreen && g.enabled && !g.auto_hide_when_idle
                        };
                        if should_restore && !win_platform::is_foreground_fullscreen() {
                            show_notch_window(&main_app, &main_notch, false);
                        }
                    }
                    _ => {}
                });
                let opaque = overlay_opaque();
                let ring_url = ring_overlay_url(&ring_addr, &token, opaque);
                match tauri::Url::parse(&ring_url) {
                    Ok(parsed) => {
                        match build_ring_window(app.app_handle(), WebviewUrl::External(parsed), !opaque) {
                            Ok(()) => eprintln!("[ring] overlay window created (hidden)"),
                            Err(e) => eprintln!("[ring] overlay window failed: {e}"),
                        }
                    }
                    Err(e) => eprintln!("[ring] overlay URL failed: {e}"),
                }

                let notch_url_str = notch_overlay_url(&ring_addr, &token, opaque);
                match tauri::Url::parse(&notch_url_str) {
                    Ok(parsed) => {
                        match build_notch_window(
                            app.app_handle(),
                            WebviewUrl::External(parsed),
                            !opaque,
                            &notch_for_setup,
                        ) {
                            Ok(()) => {
                                eprintln!("[notch] window created");
                                let show_at_start = {
                                    let g = notch_for_setup
                                        .inner
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    g.enabled && !g.auto_hide_when_idle
                                };
                                if show_at_start && !win_platform::is_foreground_fullscreen() {
                                    show_notch_window(app.app_handle(), &notch_for_setup, false);
                                }
                            }
                            Err(e) => eprintln!("[notch] window failed: {e}"),
                        }
                    }
                    Err(e) => eprintln!("[notch] URL failed: {e}"),
                }

                build_ring_tray(app.app_handle());
                match hotkey_mode() {
                    HotkeyMode::ArgvOnly => eprintln!(
                        "[ring] Wayland session: global hotkey skipped; bind a desktop shortcut to `maos-sovereign-desktop --ring` or use the tray icon"
                    ),
                    HotkeyMode::Register => {
                        let ring_shortcut =
                            register_ring_hotkey(app.app_handle(), &ring_hotkey_string(&ring.hotkey));
                        let composer_shortcut = register_composer_hotkey(
                            app.app_handle(),
                            &composer_hotkey_string(&ring.composer_hotkey),
                            ring_shortcut,
                        );
                        let dive_hotkey = voice_hotkey_string();
                        let dive_shortcut = register_dive_hotkey(
                            app.app_handle(),
                            &dive_hotkey,
                            ring_shortcut,
                            composer_shortcut,
                        );
                        if let Some(bindings) = app.try_state::<Mutex<HotkeyBindings>>() {
                            if let Ok(mut guard) = bindings.lock() {
                                guard.ring = ring_shortcut;
                                guard.composer = composer_shortcut;
                                guard.dive = dive_shortcut;
                            }
                        }
                    }
                }
                eprintln!("[ring] enabled (hotkey '{}')", ring.hotkey);
            } else {
                eprintln!("[ring] disabled: no overlay window, tray item or hotkey");
            }
            emit_notch_header_clearance(app.app_handle(), &notch_for_setup);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ring_hide,
            ring_expand,
            ring_notify,
            ring_set_overlay_expanded,
            code_pick_folder,
            code_pick_file,
            code_reveal_path,
            notch_set_state,
            notch_set_config,
            notch_header_clearance,
            notch_set_ignore_cursor,
            notch_toggle_composer,
            notch_can_auto_expand,
            notch_read_clipboard,
            notch_backdrop_status,
            notch_open_main,
            notch_start_artifact_drag
        ])
        .build(tauri::generate_context!())
        .expect("error building MAOS Sovereign desktop shell");

    app.run(move |_app_handle, event| {
        if let RunEvent::Exit = event {
            notch_for_exit.stop_poller();
            if let Ok(mut guard) = child_for_exit.lock() {
                if let Some(mut child) = guard.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn unique_test_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("maos_desktop_test_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_artifact_index(root: &Path, id: &str, path: &str, owner: Option<&str>) {
        let artifacts = root.join("artifacts");
        fs::create_dir_all(&artifacts).unwrap();
        let entry = serde_json::json!({
            "path": path,
            "owner_user_id": owner,
        });
        let mut entries = serde_json::Map::new();
        entries.insert(id.to_owned(), entry);
        let index = serde_json::json!({"artifacts": entries});
        fs::write(
            artifacts.join("index.json"),
            serde_json::to_vec(&index).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn artifact_drag_path_rejects_unknown_artifact_id() {
        let root = unique_test_dir("artifact_unknown");
        fs::create_dir_all(root.join("artifacts")).unwrap();
        fs::write(root.join("artifacts/index.json"), br#"{"artifacts":{}}"#).unwrap();

        assert!(resolve_confined_artifact_path(&root, "art_missing", "alice", false).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn artifact_drag_path_rejects_empty_and_traversal_ids() {
        let root = unique_test_dir("artifact_invalid_id");
        fs::create_dir_all(root.join("artifacts")).unwrap();
        fs::write(root.join("artifacts/index.json"), br#"{"artifacts":{}}"#).unwrap();

        for id in ["", "../report.txt", "a\\b", "a/b"] {
            assert!(resolve_confined_artifact_path(&root, id, "alice", true).is_err());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn artifact_drag_path_rejects_path_outside_artifacts_directory() {
        let root = unique_test_dir("artifact_escape");
        fs::create_dir_all(root.join("artifacts")).unwrap();
        fs::write(root.join("outside.txt"), "outside").unwrap();
        write_artifact_index(
            &root,
            "art_escape",
            "artifacts/../outside.txt",
            Some("alice"),
        );

        assert!(resolve_confined_artifact_path(&root, "art_escape", "alice", false).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn artifact_drag_path_rejects_another_users_artifact() {
        let root = unique_test_dir("artifact_owner");
        fs::create_dir_all(root.join("artifacts")).unwrap();
        fs::write(root.join("artifacts/report.txt"), "report").unwrap();
        write_artifact_index(&root, "art_owned", "artifacts/report.txt", Some("alice"));

        assert!(resolve_confined_artifact_path(&root, "art_owned", "bob", false).is_err());
        assert_eq!(
            resolve_confined_artifact_path(&root, "art_owned", "bob", true).unwrap(),
            fs::canonicalize(root.join("artifacts/report.txt")).unwrap()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_fallback_app_when_daemon_offline() {
        let url = resolve_target_url("127.0.0.1:1", None);
        assert!(matches!(url, WebviewUrl::App(_)));
    }

    #[test]
    fn extracts_stdout_token_url_and_ignores_unrelated_lines() {
        assert_eq!(
            extract_url_with_token("daemon ready on 127.0.0.1:7341"),
            None
        );
        assert_eq!(
            extract_url_with_token("Open Web GUI: http://127.0.0.1:7341/?token=abc123def,"),
            Some("http://127.0.0.1:7341/?token=abc123def".to_owned())
        );
        assert_eq!(
            extract_url_with_token("http://127.0.0.1:7341/?token="),
            None
        );
    }

    #[test]
    fn prefers_spawned_stdout_url_over_disk_token() {
        let (addr, handle) = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                if let Ok((mut conn, _)) = listener.accept() {
                    let mut req_buf = [0_u8; 256];
                    let _ = conn.read(&mut req_buf);
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    let _ = conn.flush();
                }
            });
            (addr, handle)
        };
        let spawned = format!("http://{addr}/?token=fresh_stdout_token");
        let resolved = resolve_target_url(&addr.to_string(), Some(&spawned));
        handle.join().unwrap();
        match resolved {
            WebviewUrl::External(url) => assert_eq!(url.as_str(), spawned),
            other => panic!("expected external URL, got {other:?}"),
        }
    }

    #[test]
    fn parses_data_dir_line_with_comments() {
        // Absolute on every platform (C:/... is relative outside Windows).
        #[cfg(windows)]
        let want = PathBuf::from("C:/custom/data");
        #[cfg(not(windows))]
        let want = PathBuf::from("/custom/data");
        let tmp = std::env::temp_dir().join("maos_desktop_test_cfg.toml");
        fs::write(
            &tmp,
            format!("data_dir = \"{}\" # comment\n", want.display()),
        )
        .unwrap();
        let parsed = parse_data_dir_from_toml(&tmp);
        let _ = fs::remove_file(&tmp);
        assert_eq!(parsed, Some(want));
    }

    #[test]
    fn resolves_relative_data_dir_against_config_parent() {
        let root = unique_test_dir("rel_parent");
        let cfg = root.join("sovereign.toml");
        fs::write(
            &cfg,
            "[server]\nbind_host = \"127.0.0.1\"\ndata_dir = \"./data\"\n",
        )
        .unwrap();

        let parsed = parse_data_dir_from_toml(&cfg);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(parsed, Some(root.join("data")));
    }

    #[test]
    fn preserves_hash_inside_quotes_and_strips_trailing_comments() {
        let root = unique_test_dir("hash_quotes");
        let cfg_double = root.join("double.toml");
        fs::write(
            &cfg_double,
            "[server]\ndata_dir = \"./team#1/data#dir\" # inline comment\n",
        )
        .unwrap();
        assert_eq!(
            parse_data_dir_from_toml(&cfg_double),
            Some(root.join("team#1/data#dir"))
        );

        let cfg_single = root.join("single.toml");
        fs::write(
            &cfg_single,
            "[server]\ndata_dir = 'sub#dir\\inner' # single-quoted literal\n",
        )
        .unwrap();
        assert_eq!(
            parse_data_dir_from_toml(&cfg_single),
            Some(root.join("sub#dir\\inner"))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ignores_unrelated_sections_and_prefers_server_section() {
        let root = unique_test_dir("sections");
        let cfg = root.join("sovereign.toml");
        fs::write(
            &cfg,
            "[other]\n\
             data_dir = \"./wrong\"\n\
             [runtime]\n\
             data_dir = \"./also_wrong\"\n\
             [server]\n\
             data_dir_backup = \"./not_this\"\n\
             data_dir = \"./server_data\" # keep this\n\
             [[items]]\n\
             data_dir = \"./wrong_array\"\n",
        )
        .unwrap();
        assert_eq!(
            parse_data_dir_from_toml(&cfg),
            Some(root.join("server_data"))
        );

        let cfg_only_other = root.join("other_only.toml");
        fs::write(&cfg_only_other, "[other]\ndata_dir = \"./wrong\"\n").unwrap();
        assert_eq!(parse_data_dir_from_toml(&cfg_only_other), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probes_two_levels_up_from_desktop_src_tauri() {
        let root = unique_test_dir("two_levels");
        let tauri_cwd = root.join("desktop").join("src-tauri");
        let data_dir = root.join("custom_data");
        let bin_dir = root.join("target").join("debug");
        fs::create_dir_all(&tauri_cwd).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();

        fs::write(
            root.join("sovereign.toml"),
            "[server]\ndata_dir = \"./custom_data\"\n",
        )
        .unwrap();
        fs::write(data_dir.join("daemon.token"), "tok_from_root\n").unwrap();
        fs::write(bin_dir.join("sovereign.exe"), b"").unwrap();

        let token_candidates = collect_relative_token_candidates(Some(&tauri_cwd));
        let found_token = token_candidates
            .iter()
            .find_map(|p| read_token_from_file(p));
        assert_eq!(found_token.as_deref(), Some("tok_from_root"));
        assert!(token_candidates
            .iter()
            .any(|p| p.ends_with("data/daemon.token") || p.ends_with("data\\daemon.token")));

        let bins = collect_relative_daemon_bins(Some(&tauri_cwd));
        assert!(bins
            .iter()
            .any(|p| *p == tauri_cwd.join("../../target/debug/sovereign.exe")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn strict_http_status_line_validation() {
        assert!(is_http_200_status_line("HTTP/1.1 200 OK\r\n\r\n"));
        assert!(is_http_200_status_line("HTTP/1.0 200 OK\r\n\r\n"));
        assert!(is_http_200_status_line("HTTP/1.1 200\r\n\r\n"));

        assert!(!is_http_200_status_line(
            "HTTP/1.1 503 Service Unavailable\r\nX-Fallback: 200\r\n\r\n200"
        ));
        assert!(!is_http_200_status_line(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 200\r\n\r\n"
        ));
        assert!(!is_http_200_status_line("HTTP/1.1 2000 Weird\r\n\r\n"));
        assert!(!is_http_200_status_line("HTTP/2 200 OK\r\n\r\n"));
        assert!(!is_http_200_status_line(" HTTP/1.1 200 OK\r\n\r\n"));
        assert!(!is_http_200_status_line("HTTP/1.1\r\n200 OK\r\n\r\n"));
        assert!(!is_http_200_status_line(""));
    }

    #[test]
    fn daemon_is_healthy_checks_actual_tcp_status_line() {
        let spawn_mock_http = |response: &'static [u8]| -> (SocketAddr, thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                if let Ok((mut conn, _)) = listener.accept() {
                    let mut req_buf = [0_u8; 256];
                    let _ = conn.read(&mut req_buf);
                    let _ = conn.write_all(response);
                    let _ = conn.flush();
                }
            });
            (addr, handle)
        };

        let (bad_addr, bad_handle) = spawn_mock_http(
            b"HTTP/1.1 503 Service Unavailable\r\nX-Fake: 200\r\nContent-Length: 3\r\n\r\n200",
        );
        assert!(!daemon_is_healthy(&bad_addr.to_string()));
        bad_handle.join().unwrap();

        let (ok_addr, ok_handle) =
            spawn_mock_http(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        assert!(daemon_is_healthy(&ok_addr.to_string()));
        ok_handle.join().unwrap();
    }

    #[test]
    fn find_canonical_config_follows_installed_precedence() {
        let root = unique_test_dir("canonical_cfg_precedence");
        let explicit_dir = root.join("explicit");
        let data_dir = root.join("data_dir");
        let local_app_upper = root.join("local_app_upper");
        let local_app_lower = root.join("local_app_lower");
        let local_upper = local_app_upper.join("MAOS-Sovereign");
        let local_lower = local_app_lower.join("maos-sovereign");
        let exe_dir = root.join("install");
        let cwd_root = root.join("repo");
        let tauri_cwd = cwd_root.join("desktop").join("src-tauri");
        for dir in [
            &explicit_dir,
            &data_dir,
            &local_upper,
            &local_lower,
            &exe_dir,
            &tauri_cwd,
        ] {
            fs::create_dir_all(dir).unwrap();
        }

        let explicit_cfg = explicit_dir.join("custom.toml");
        let data_cfg = data_dir.join("sovereign.toml");
        let upper_cfg = local_upper.join("sovereign.toml");
        let lower_cfg = local_lower.join("sovereign.toml");
        let exe_cfg = exe_dir.join("sovereign.toml");
        let cwd_cfg = cwd_root.join("sovereign.toml");
        for cfg in [
            &explicit_cfg,
            &data_cfg,
            &upper_cfg,
            &lower_cfg,
            &exe_cfg,
            &cwd_cfg,
        ] {
            fs::write(cfg, "[server]\nport = 7341\n").unwrap();
        }

        let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let data_str = data_dir.to_string_lossy().into_owned();
        let local_upper_str = local_app_upper.to_string_lossy().into_owned();
        let local_lower_str = local_app_lower.to_string_lossy().into_owned();
        let explicit_str = explicit_cfg.to_string_lossy().into_owned();
        let missing_str = root.join("missing.toml").to_string_lossy().into_owned();

        assert_eq!(
            find_canonical_config_with(
                Some(&explicit_str),
                Some(&data_str),
                Some(&local_upper_str),
                Some(&exe_dir),
                Some(&tauri_cwd),
            ),
            Some(canon(&explicit_cfg))
        );

        assert_eq!(
            find_canonical_config_with(
                Some(&missing_str),
                Some(&data_str),
                Some(&local_upper_str),
                Some(&exe_dir),
                Some(&tauri_cwd),
            ),
            Some(canon(&data_cfg))
        );

        fs::remove_file(&data_cfg).unwrap();
        assert_eq!(
            find_canonical_config_with(
                Some("   "),
                Some(&data_str),
                Some(&local_upper_str),
                Some(&exe_dir),
                Some(&tauri_cwd),
            ),
            Some(canon(&upper_cfg))
        );

        // Verify lowercase fallback when only `maos-sovereign/sovereign.toml` exists.
        assert_eq!(
            find_canonical_config_with(
                None,
                None,
                Some(&local_lower_str),
                Some(&exe_dir),
                Some(&tauri_cwd),
            ),
            Some(canon(&lower_cfg))
        );

        fs::remove_file(&lower_cfg).unwrap();
        assert_eq!(
            find_canonical_config_with(
                None,
                None,
                Some(&local_lower_str),
                Some(&exe_dir),
                Some(&tauri_cwd),
            ),
            Some(canon(&exe_cfg))
        );

        fs::remove_file(&exe_cfg).unwrap();
        assert_eq!(
            find_canonical_config_with(None, None, None, Some(&exe_dir), Some(&tauri_cwd)),
            Some(canon(&cwd_cfg))
        );

        fs::remove_file(&cwd_cfg).unwrap();
        assert_eq!(
            find_canonical_config_with(None, None, None, Some(&exe_dir), Some(&tauri_cwd)),
            None
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installed_exe_dir_config_resolves_custom_data_dir_token() {
        let root = unique_test_dir("exe_dir_token");
        let exe_dir = root.join("ProgramFiles").join("MAOS Sovereign");
        let custom_data = root.join("ProgramFiles").join("data");
        let unrelated_cwd = root.join("anywhere");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&custom_data).unwrap();
        fs::create_dir_all(&unrelated_cwd).unwrap();

        let exe_cfg = exe_dir.join("sovereign.toml");
        fs::write(&exe_cfg, "[server]\ndata_dir = \"../data\"\n").unwrap();
        fs::write(custom_data.join("daemon.token"), "tok_installed\n").unwrap();

        let found_cfg =
            find_canonical_config_with(None, None, None, Some(&exe_dir), Some(&unrelated_cwd))
                .expect("expected exe_dir sovereign.toml");
        let parsed_data =
            parse_data_dir_from_toml(&found_cfg).expect("expected data_dir from exe_dir config");
        let tok = read_token_from_file(&parsed_data.join("daemon.token"));
        assert_eq!(tok.as_deref(), Some("tok_installed"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_daemon_command_sets_expected_program_and_args() {
        let args = vec![
            "daemon".to_owned(),
            "--config".to_owned(),
            "C:\\install\\sovereign.toml".to_owned(),
        ];
        let cmd = build_daemon_command(Path::new("sovereign.exe"), &args);
        assert_eq!(cmd.get_program(), std::ffi::OsStr::new("sovereign.exe"));
        let collected: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(collected, args);
    }

    #[test]
    fn ring_overlay_position_bottom_right() {
        for (mx, my, mw, mh) in [
            (0.0, 0.0, 1920.0, 1080.0),
            (1920.0, 0.0, 2560.0, 1440.0),
            (-1280.0, 100.0, 1280.0, 1024.0),
        ] {
            let (x, y) = ring_overlay_position(mx, my, mw, mh);
            assert!(x >= mx && y >= my, "window inside {mx},{my}");
            assert!((x + RING_WINDOW_W + RING_MARGIN - (mx + mw)).abs() < 1e-6);
            assert!((y + RING_WINDOW_H + RING_MARGIN - (my + mh)).abs() < 1e-6);
        }
    }

    #[test]
    fn ring_overlay_rect_respects_dpi_scale_and_work_area() {
        // 1920x1080 physical @ 125% DPI (1536x864 logical), 48px taskbar (work height 1020 physical).
        let r125 = ring_overlay_rect_for_monitor(0, 0, 1920, 1020, 1.25);
        assert!((r125.logical_w - RING_WINDOW_W).abs() < 1e-6);
        assert!((r125.logical_h - RING_WINDOW_H).abs() < 1e-6);
        assert!((r125.logical_x - (1536.0 - 480.0 - 24.0)).abs() < 1e-6);
        assert!((r125.logical_y - (816.0 - 680.0 - 24.0)).abs() < 1e-6);
        assert!(r125.logical_x + r125.logical_w <= 1536.0);
        assert!(r125.logical_y + r125.logical_h <= 816.0);
        assert!(r125.physical_x + (r125.logical_w * 1.25).round() as i32 <= 1920);
        assert!(r125.physical_y + (r125.logical_h * 1.25).round() as i32 <= 1020);

        // 1920x1080 physical @ 150% DPI (1280x720 logical, work height 1008 -> 672 logical).
        let r150 = ring_overlay_rect_for_monitor(0, 0, 1920, 1008, 1.5);
        assert!(r150.logical_h <= 672.0 - RING_MARGIN);
        assert!(r150.logical_x >= 0.0 && r150.logical_x + r150.logical_w <= 1280.0);
        assert!(r150.logical_y >= 0.0 && r150.logical_y + r150.logical_h <= 672.0);
        assert!(r150.physical_x + (r150.logical_w * 1.5).round() as i32 <= 1920);
        assert!(r150.physical_y + (r150.logical_h * 1.5).round() as i32 <= 1008);

        // Expanded drawer overlay must stay bounded inside 150% DPI work area.
        let exp150 = ring_overlay_rect_for_monitor_sized(
            0,
            0,
            1920,
            1008,
            1.5,
            RING_WINDOW_EXPANDED_W,
            RING_WINDOW_EXPANDED_H,
        );
        assert!(exp150.logical_x >= 0.0 && exp150.logical_x + exp150.logical_w <= 1280.0);
        assert!(exp150.logical_y >= 0.0 && exp150.logical_y + exp150.logical_h <= 672.0);
        assert!(exp150.physical_x + (exp150.logical_w * 1.5).round() as i32 <= 1920);
        assert!(exp150.physical_y + (exp150.logical_h * 1.5).round() as i32 <= 1008);
    }

    #[test]
    fn window_needs_reposition_detects_offscreen_overlay() {
        let areas = vec![(0, 0, 1920, 1020)];
        // Old broken placement on 125% DPI: x=1770 physical -> right edge 2370 > 1920.
        assert!(window_needs_reposition(1770, 470, 600, 850, &areas));
        // Properly clamped bottom-right placement fits completely inside work area.
        assert!(!window_needs_reposition(1290, 140, 600, 850, &areas));
    }

    #[test]
    fn second_instance_args_with_ring_flag_request_toggle() {
        assert_eq!(
            second_instance_action(&["app".to_owned(), "--ring".to_owned()]),
            SecondInstanceAction::ToggleRing
        );
        assert_eq!(
            second_instance_action(&["app".to_owned()]),
            SecondInstanceAction::FocusMain
        );
    }

    #[test]
    fn ring_overlay_url_has_token_and_overlay_hash() {
        let url = ring_overlay_url("127.0.0.1:7341", "tok123", false);
        assert!(
            url.contains("tok123") && url.contains("#/ring-overlay"),
            "{url}"
        );
        let opaque = ring_overlay_url("127.0.0.1:7341", "tok123", true);
        assert!(
            opaque.contains("opaque=1") && opaque.contains("#/ring-overlay"),
            "{opaque}"
        );
    }

    #[test]
    fn ring_config_parse() {
        match decide_ring_fetch(200, r#"{"enabled":true,"hotkey":"Ctrl+Shift+Space"}"#) {
            RingFetch::Answered(c) => {
                assert!(c.enabled);
                assert_eq!(c.hotkey, "Ctrl+Shift+Space");
            }
            RingFetch::Transient => panic!("200 must be decisive"),
        }
        match decide_ring_fetch(404, "") {
            RingFetch::Answered(c) => assert!(!c.enabled),
            RingFetch::Transient => panic!("404 must be decisive"),
        }
        match decide_ring_fetch(200, "not json{{{") {
            RingFetch::Answered(c) => assert!(!c.enabled),
            RingFetch::Transient => panic!("garbage must not panic"),
        }
    }

    #[test]
    fn hotkey_in_use_falls_back_to_tray() {
        match ring_hotkey_or_tray("!!! not a shortcut") {
            Ok(_) => panic!("invalid string must not parse"),
            Err(HotkeyFallback::TrayOnly { .. }) => {}
        }
        assert!(ring_hotkey_or_tray("Ctrl+Shift+Space").is_ok());
    }

    #[test]
    fn notify_clips_title_and_body() {
        assert_eq!(clip_notify_text("short", 60), "short");
        assert_eq!(clip_notify_text(&"a".repeat(70), 60).chars().count(), 60);
        assert_eq!(clip_notify_text(&"b".repeat(250), 200).chars().count(), 200);
        // Multi-byte chars are never split.
        assert_eq!(clip_notify_text("héllo→", 5), "héllo");
    }

    #[test]
    fn opaque_page_only_where_transparency_cannot_work() {
        assert!(!overlay_opaque_for_session(None, None));
        assert!(!overlay_opaque_for_session(
            Some("wayland".to_owned()),
            None
        ));
        assert!(overlay_opaque_for_session(Some("x11".to_owned()), None));
        assert!(!overlay_opaque_for_session(
            Some("x11".to_owned()),
            Some("0".to_owned())
        ));
    }

    #[test]
    fn hotkey_env_override_wins_over_config() {
        assert_eq!(
            ring_hotkey_with_override("Ctrl+Shift+Space", Some("Alt+R".to_owned())),
            "Alt+R"
        );
        assert_eq!(
            ring_hotkey_with_override("Ctrl+Shift+Space", Some("  ".to_owned())),
            "Ctrl+Shift+Space"
        );
        assert_eq!(
            ring_hotkey_with_override("Ctrl+Shift+Space", None),
            "Ctrl+Shift+Space"
        );
    }

    #[test]
    fn wayland_session_skips_hotkey_registration() {
        assert_eq!(
            hotkey_mode_for_session(Some("wayland".to_owned())),
            HotkeyMode::ArgvOnly
        );
        assert_eq!(
            hotkey_mode_for_session(Some("x11".to_owned())),
            HotkeyMode::Register
        );
        assert_eq!(hotkey_mode_for_session(None), HotkeyMode::Register);
    }

    #[test]
    fn ring_expand_hash_validates_run_id() {
        assert_eq!(
            ring_expand_hash(Some("rr_3fa9c2d41b07")),
            "#/ring/rr_3fa9c2d41b07"
        );
        assert_eq!(ring_expand_hash(None), "#/ring");
        assert_eq!(ring_expand_hash(Some("")), "#/ring");
        // Quote / JS-breakout attempts fall back to the plain ring view.
        assert_eq!(ring_expand_hash(Some("x';alert(1);//")), "#/ring");
        assert_eq!(ring_expand_hash(Some("a b")), "#/ring");
        // The JS assignment is built from a JSON-serialised string.
        assert_eq!(
            ring_expand_js(Some("rr_1")),
            "location.hash = \"#/ring/rr_1\""
        );
    }

    #[test]
    fn spawned_url_yields_token_and_addr() {
        let url = "http://127.0.0.1:8123/?token=fresh_token_1";
        assert_eq!(token_from_url(url).as_deref(), Some("fresh_token_1"));
        assert_eq!(addr_from_url(url).as_deref(), Some("127.0.0.1:8123"));
        assert_eq!(token_from_url("http://127.0.0.1:8123/"), None);
        assert_eq!(addr_from_url("not a url"), None);
    }

    #[test]
    fn resolve_socket_addr_accepts_localhost() {
        assert!(resolve_socket_addr("127.0.0.1:7341").is_some());
        assert!(resolve_socket_addr("localhost:7341").is_some());
        assert!(resolve_socket_addr("256.256.256.256:1").is_none());
    }

    const REQUIRED_WINDOW_PERMS: &[&str] = &[
        "core:window:allow-start-dragging",
        "core:window:allow-minimize",
        "core:window:allow-toggle-maximize",
        "core:window:allow-is-maximized",
        "core:window:allow-close",
    ];

    fn capability_permissions(name: &str) -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("capabilities")
            .join(name);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let val: serde_json::Value =
            serde_json::from_str(&text).expect("capability file must be valid JSON");
        val.get("permissions")
            .and_then(|v| v.as_array())
            .expect("capabilities file must have a permissions array")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }

    #[test]
    fn frameless_main_window_capabilities_grant_window_control() {
        for file in ["default.json", "ring.json"] {
            let perms = capability_permissions(file);
            for required in REQUIRED_WINDOW_PERMS {
                assert!(
                    perms.iter().any(|p| p == required),
                    "{file} must grant {required}"
                );
            }
        }
        // Existing grants must survive: ring remote-control commands and the
        // loopback-only remote URL constraints.
        let ring = capability_permissions("ring.json");
        for kept in [
            "allow-ring-hide",
            "allow-ring-expand",
            "allow-ring-notify",
            "allow-ring-set-overlay-expanded",
        ] {
            assert!(ring.iter().any(|p| p == kept), "ring.json lost {kept}");
        }
        const {
            assert!(
                !MAIN_WINDOW_DECORATIONS,
                "main window must stay frameless (decorations(false))"
            );
        }
    }

    #[test]
    fn notch_rect_for_monitor_centers_within_one_px_across_dpi_and_taskbar_sides() {
        // Test 100%, 125%, 150%, 200% scaling with bottom, top, and left taskbars.
        let cases = [
            // (wa_x, wa_y, wa_w, wa_h, scale, tw, th, label)
            (0, 0, 1920, 1032, 1.0, 240.0, 40.0, "100% bottom taskbar"),
            (0, 0, 1920, 1032, 1.25, 240.0, 40.0, "125% bottom taskbar"),
            (0, 0, 1920, 1020, 1.5, 240.0, 40.0, "150% bottom taskbar"),
            (0, 0, 3840, 2064, 2.0, 240.0, 40.0, "200% bottom taskbar"),
            (0, 0, 1920, 1032, 1.0, 241.0, 40.0, "100% odd width"),
            (0, 60, 1920, 1020, 1.25, 420.0, 180.0, "125% top taskbar"),
            (72, 0, 1848, 1080, 1.25, 420.0, 180.0, "125% left taskbar"),
            (
                -1920,
                48,
                1920,
                1032,
                1.5,
                320.0,
                96.0,
                "150% secondary top taskbar",
            ),
        ];

        for (wa_x, wa_y, wa_w, wa_h, scale, tw, th, label) in cases {
            let r = notch_rect_for_monitor(wa_x, wa_y, wa_w, wa_h, scale, tw, th);
            let mon_y = wa_y as f64 / scale;
            assert!(
                (r.logical_y - (mon_y + 8.0)).abs() < 1e-6,
                "{label}: expected logical_y={}, got {}",
                mon_y + 8.0,
                r.logical_y
            );

            let phys_w = (r.logical_w * scale).round() as i32;
            let phys_h = (r.logical_h * scale).round() as i32;
            let left_gap = r.physical_x - wa_x;
            let right_gap = (wa_x + wa_w as i32) - (r.physical_x + phys_w);
            assert!(
                (left_gap - right_gap).abs() <= 1,
                "{label}: physical centering off by >1 px (left_gap={left_gap}, right_gap={right_gap}, scale={scale})"
            );
            assert!(r.physical_x >= wa_x, "{label}: clips left of work area");
            assert!(
                r.physical_x + phys_w <= wa_x + wa_w as i32,
                "{label}: clips right of work area"
            );
            assert!(r.physical_y >= wa_y, "{label}: overlaps top taskbar");
            assert!(
                r.physical_y + phys_h <= wa_y + wa_h as i32,
                "{label}: clips bottom of work area"
            );
        }
    }

    #[test]
    fn notch_header_clearance_tracks_top_edge_dpi_and_visibility_gates() {
        for (main_y, scale) in [(100, 1.0), (120, 1.0), (172, 1.5)] {
            assert!(notch_occludes_header(
                true, true, true, false, main_y, 100, scale
            ));
        }
        assert!(!notch_occludes_header(
            true, true, true, false, 200, 100, 1.0
        ));
        assert!(!notch_occludes_header(
            false, true, true, false, 100, 100, 1.0
        ));
        assert!(!notch_occludes_header(
            true, false, true, false, 100, 100, 1.0
        ));
        assert!(!notch_occludes_header(
            true, true, false, false, 100, 100, 1.0
        ));
        assert!(!notch_occludes_header(
            true, true, true, true, 100, 100, 1.0
        ));
    }

    #[test]
    fn notch_rect_for_monitor_clamps_oversized_target() {
        let r = notch_rect_for_monitor(0, 40, 800, 560, 1.0, 1200.0, 900.0);
        assert_eq!(r.logical_w, 800.0);
        assert_eq!(r.logical_h, 552.0);
        assert_eq!(r.logical_x, 0.0);
        assert_eq!(r.logical_y, 48.0);
        assert_eq!(r.physical_x, 0);
        assert_eq!(r.physical_y, 48);
    }

    #[test]
    fn notch_privacy_breach_overrides_auto_hide_and_expansion_respects_idle_or_focus() {
        assert!(!notch_auto_hide_enabled(true, true));
        assert!(notch_should_show(true, true, false, true));
        assert!(!notch_should_show(false, false, false, true));
        assert!(!notch_can_expand(false, 5_000, false));
        assert!(!notch_can_expand(true, 1_999, false));
        assert!(notch_can_expand(true, 2_000, false));
        assert!(notch_can_expand(true, 0, true));
    }

    #[test]
    fn notch_resting_rect_stays_within_pill_margin_and_centered() {
        for (x, y, w, h, scale) in [
            (0, 0, 1920, 1080, 1.0),
            (0, 0, 2560, 1440, 1.25),
            (-1920, 0, 1920, 1080, 1.5),
            (0, 0, 3840, 2160, 2.0),
        ] {
            let rect = notch_rect_for_monitor(x, y, w, h, scale, NOTCH_DEFAULT_W, NOTCH_DEFAULT_H);
            let width = (rect.logical_w * scale).round() as i32;
            let height = (rect.logical_h * scale).round() as i32;
            let left = rect.physical_x - x;
            let right = x + w as i32 - (rect.physical_x + width);
            assert!(rect.logical_w <= NOTCH_DEFAULT_W + 24.0);
            assert!(rect.logical_h <= NOTCH_DEFAULT_H + 24.0);
            assert!(
                (left - right).abs() <= 1,
                "notch must stay horizontally centered"
            );
            assert_eq!(height, (NOTCH_DEFAULT_H * scale).round() as i32);
        }
    }

    #[test]
    fn notch_overlay_url_sets_notch_hash_and_token() {
        assert_eq!(
            notch_overlay_url("127.0.0.1:7341", "tok123", false),
            "http://127.0.0.1:7341/?token=tok123#/notch"
        );
        assert_eq!(
            notch_overlay_url("127.0.0.1:7341", "tok123", true),
            "http://127.0.0.1:7341/?token=tok123&opaque=1#/notch"
        );
        assert_eq!(
            notch_overlay_url("127.0.0.1:7341", "", false),
            "http://127.0.0.1:7341#/notch"
        );
    }

    #[test]
    fn composer_hotkey_override_and_dispatch_behave_cleanly() {
        assert_eq!(composer_hotkey_with_override("", None), "Ctrl+Alt+Space");
        assert_eq!(
            composer_hotkey_with_override("Ctrl+Shift+N", None),
            "Ctrl+Shift+N"
        );
        assert_eq!(
            composer_hotkey_with_override("Ctrl+Shift+N", Some("Alt+Space".to_owned())),
            "Alt+Space"
        );

        let ring_sc = Shortcut::from_str("Ctrl+Shift+Space").unwrap();
        let comp_sc = Shortcut::from_str("Ctrl+Alt+Space").unwrap();
        assert_eq!(
            classify_hotkey_action(&comp_sc, Some(&ring_sc), Some(&comp_sc)),
            HotkeyDispatch::ToggleComposer
        );
        assert_eq!(
            classify_hotkey_action(&ring_sc, Some(&ring_sc), Some(&comp_sc)),
            HotkeyDispatch::ToggleRing
        );

        assert!(next_composer_open_state(false, true));
        assert!(next_composer_open_state(false, false));
        assert!(next_composer_open_state(true, false));
        assert!(!next_composer_open_state(true, true));
    }

    #[test]
    fn desktop_data_dir_falls_back_to_config_parent_when_toml_omits_data_dir() {
        let dir = unique_test_dir("cfg_parent");
        let cfg = dir.join("sovereign.toml");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&cfg, "[server]\nport = 7341\n").unwrap();

        assert_eq!(desktop_data_dir_from(None, Some(&cfg)), dir);
        assert_eq!(
            desktop_data_dir_from(Some("C:\\override-data"), Some(&cfg)),
            PathBuf::from("C:\\override-data")
        );

        let custom = dir.join("custom-state");
        fs::write(
            &cfg,
            format!(
                "[server]\ndata_dir = \"{}\"\n",
                custom.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        assert_eq!(desktop_data_dir_from(None, Some(&cfg)), custom);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_picker_stdout_trims_and_rejects_empty() {
        assert_eq!(parse_picker_stdout(""), None);
        assert_eq!(parse_picker_stdout("  \r\n "), None);
        assert_eq!(
            parse_picker_stdout("C:\\Users\\Alice\\repo folder\r\n"),
            Some("C:\\Users\\Alice\\repo folder".to_owned())
        );
    }

    #[cfg(windows)]
    #[test]
    fn picker_uses_native_ifileopendialog_not_legacy_dialogs() {
        let folder = ps_picker_script(true);
        for token in [
            "Add-Type",
            "IFileOpenDialog",
            "FileOpenDialog",
            "[Picker]::ShowFolder()",
            "FOS_PICKFOLDERS",
            "0x20",
            "GetResult",
            "GetDisplayName",
            "Show(",
        ] {
            assert!(
                folder.contains(token),
                "folder picker script must contain native dialog marker {token}"
            );
        }
        assert!(
            !folder.contains("[Picker]::ShowFile()"),
            "folder script must open the folder dialog"
        );
        for legacy in ["FolderBrowserDialog", "ShowDialog", "SHBrowseForFolder"] {
            assert!(
                !folder.contains(legacy),
                "folder picker must not use legacy {legacy}"
            );
        }

        let file = ps_picker_script(false);
        for token in [
            "Add-Type",
            "IFileOpenDialog",
            "FileOpenDialog",
            "[Picker]::ShowFile()",
            "GetResult",
            "GetDisplayName",
            "Show(",
        ] {
            assert!(
                file.contains(token),
                "file picker script must contain native dialog marker {token}"
            );
        }
        assert!(
            !file.contains("[Picker]::ShowFolder()"),
            "file script must open the file dialog"
        );
        for legacy in ["FolderBrowserDialog", "ShowDialog", "SHBrowseForFolder"] {
            assert!(
                !file.contains(legacy),
                "file picker must not use legacy {legacy}"
            );
        }
    }

    #[test]
    fn code_reveal_stays_inside_workspace_root() {
        let root = unique_test_dir("reveal_ok");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        let root_str = root.to_string_lossy().into_owned();

        let inside = resolve_reveal_target("src/main.rs", &root_str).unwrap();
        assert_eq!(inside.file_name().unwrap(), "main.rs");
        let canon_root = fs::canonicalize(&root).unwrap();
        assert!(inside.starts_with(&canon_root));

        let abs = resolve_reveal_target(
            &root.join("src/main.rs").to_string_lossy(),
            &root_str,
        )
        .unwrap();
        assert_eq!(abs, inside);

        for bad in ["", "   ", "../outside", "..", "src/../../outside"] {
            assert!(
                resolve_reveal_target(bad, &root_str).is_err(),
                "must refuse {bad:?}"
            );
        }
        assert!(resolve_reveal_target(
            &root.join("does-not-exist.rs").to_string_lossy(),
            &root_str
        )
        .is_err());
        assert!(resolve_reveal_target("src/main.rs", &root.join("missing-root").to_string_lossy()).is_err());
        assert!(resolve_reveal_target("src/main.rs", &root_str).is_ok());

        // The root itself is not a reveal target.
        assert!(resolve_reveal_target(".", &root_str).is_err());

        // Sibling directory outside the root is refused.
        let sibling = root.parent().unwrap().join("reveal_sibling");
        fs::create_dir_all(&sibling).unwrap();
        assert!(resolve_reveal_target(
            &sibling.to_string_lossy(),
            &root_str
        )
        .is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&sibling);
    }

    #[test]
    fn code_reveal_capability_granted() {
        assert!(capability_permissions("default.json")
            .iter()
            .any(|p| p == "allow-code-reveal-path"));
    }

    #[test]
    fn picker_and_notch_capabilities_match_contract() {
        for file in ["default.json", "ring.json"] {
            let perms = capability_permissions(file);
            for perm in ["allow-code-pick-folder", "allow-code-pick-file"] {
                assert!(perms.iter().any(|p| p == perm), "{file} must grant {perm}");
            }
        }

        let notch_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("capabilities")
            .join("notch.json");
        let notch_val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&notch_path).expect("read notch.json"))
                .expect("valid JSON in notch.json");
        let windows: Vec<&str> = notch_val["windows"]
            .as_array()
            .expect("notch windows array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(windows, vec!["notch", "main"]);
        let notch_perms = capability_permissions("notch.json");
        for perm in [
            "allow-notch-set-state",
            "allow-notch-set-config",
            "allow-notch-set-ignore-cursor",
            "allow-notch-toggle-composer",
            "allow-notch-can-auto-expand",
            "allow-notch-read-clipboard",
            "allow-notch-backdrop-status",
            "allow-notch-open-main",
            "allow-notch-start-artifact-drag",
            "allow-ring-hide",
            "allow-ring-expand",
            "allow-ring-notify",
        ] {
            assert!(
                notch_perms.iter().any(|p| p == perm),
                "notch.json must grant {perm}"
            );
        }
    }

    #[test]
    fn dive_hotkey_routes_to_ring_overlay_when_visible_and_never_both() {
        assert_eq!(pick_dive_hotkey_target(true, true, false), RING_WINDOW_LABEL);
        assert_eq!(pick_dive_hotkey_target(true, false, false), RING_WINDOW_LABEL);
        assert_eq!(pick_dive_hotkey_target(true, false, true), "main");
        assert_eq!(pick_dive_hotkey_target(false, false, true), "main");
        assert_eq!(pick_dive_hotkey_target(false, false, false), "main");
    }

    #[test]
    fn voice_hotkey_reads_toml_and_defaults_to_ctrl_shift_s() {
        assert_eq!(DEFAULT_DIVE_HOTKEY, "Ctrl+Shift+S");
        let dir = std::env::temp_dir().join(format!("maos_voice_hotkey_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("sovereign.toml");
        std::fs::write(&cfg, "[ring]\nhotkey = \"Ctrl+Shift+Space\"\n").unwrap();
        assert_eq!(parse_voice_hotkey_from_toml(&cfg), None);
        std::fs::write(&cfg, "[voice]\nhotkey = \"Ctrl+Alt+V\" # custom\n").unwrap();
        assert_eq!(
            parse_voice_hotkey_from_toml(&cfg).as_deref(),
            Some("Ctrl+Alt+V")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn header_clearance_command_is_granted_to_main_only() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("capabilities")
            .join("default.json");
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(value["windows"], serde_json::json!(["main"]));
        assert!(capability_permissions("default.json")
            .iter()
            .any(|permission| permission == "allow-notch-header-clearance"));
    }
}
