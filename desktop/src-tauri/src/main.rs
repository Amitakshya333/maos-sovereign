#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use tauri::{RunEvent, WebviewUrl, WebviewWindowBuilder};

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

fn main() {
    let daemon_addr = std::env::var("MAOS_DAEMON_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_owned());
    let child_handle: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let child_for_setup = Arc::clone(&child_handle);
    let child_for_exit = Arc::clone(&child_handle);
    let addr_for_setup = daemon_addr;

    let app = tauri::Builder::default()
        .setup(move |app| {
            let (spawned, spawned_url) = spawn_daemon_if_needed(&addr_for_setup);
            if let Ok(mut guard) = child_for_setup.lock() {
                *guard = spawned;
            }
            let target = resolve_target_url(&addr_for_setup, spawned_url.as_deref());
            WebviewWindowBuilder::new(app, "main", target)
                .title("MAOS Sovereign")
                .inner_size(1280.0, 840.0)
                .min_inner_size(960.0, 640.0)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error building MAOS Sovereign desktop shell");

    app.run(move |_app_handle, event| {
        if let RunEvent::Exit = event {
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
        let tmp = std::env::temp_dir().join("maos_desktop_test_cfg.toml");
        fs::write(&tmp, "data_dir = \"C:/custom/data\" # comment\n").unwrap();
        let parsed = parse_data_dir_from_toml(&tmp);
        let _ = fs::remove_file(&tmp);
        assert_eq!(parsed, Some(PathBuf::from("C:/custom/data")));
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
}
