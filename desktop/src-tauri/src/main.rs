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

fn find_daemon_token() -> Option<String> {
    if let Ok(tok) = std::env::var("MAOS_SOVEREIGN_TOKEN") {
        let t = tok.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }

    let mut candidates = Vec::<PathBuf>::new();
    if let Ok(dir) = std::env::var("MAOS_DATA_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed).join("daemon.token"));
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app.trim();
        if !trimmed.is_empty() {
            candidates.push(
                PathBuf::from(trimmed)
                    .join("MAOS-Sovereign")
                    .join("daemon.token"),
            );
            candidates.push(
                PathBuf::from(trimmed)
                    .join("maos-sovereign")
                    .join("daemon.token"),
            );
        }
    }
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
        let trimmed = xdg_data.trim();
        if !trimmed.is_empty() {
            candidates.push(
                PathBuf::from(trimmed)
                    .join("maos-sovereign")
                    .join("daemon.token"),
            );
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            candidates.push(
                PathBuf::from(trimmed)
                    .join("Library")
                    .join("Application Support")
                    .join("maos-sovereign")
                    .join("daemon.token"),
            );
            candidates
                .push(PathBuf::from(trimmed).join(".local/share/maos-sovereign/daemon.token"));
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

fn find_canonical_config() -> Option<PathBuf> {
    if let Ok(env_cfg) = std::env::var("SOVEREIGN_CONFIG") {
        let trimmed = env_cfg.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(fs::canonicalize(&p).unwrap_or(p));
            }
        }
    }
    for rel in CONFIG_CANDIDATES {
        let p = PathBuf::from(rel);
        if p.is_file() {
            return Some(fs::canonicalize(&p).unwrap_or(p));
        }
    }
    None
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
    if let Ok(data_dir) = std::env::var("MAOS_DATA_DIR") {
        let trimmed = data_dir.trim();
        if !trimmed.is_empty() {
            daemon_args.push("--data-dir".to_owned());
            daemon_args.push(trimmed.to_owned());
        }
    }

    for bin in bins {
        let mut cmd = Command::new(&bin);
        cmd.args(&daemon_args).stdout(Stdio::piped());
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
}
