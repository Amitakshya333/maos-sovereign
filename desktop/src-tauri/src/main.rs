#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tauri::{RunEvent, WebviewUrl, WebviewWindowBuilder};

const DEFAULT_ADDR: &str = "127.0.0.1:7341";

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
    let mut buf = [0_u8; 256];
    let n = stream.read(&mut buf).unwrap_or(0);
    std::str::from_utf8(&buf[..n])
        .map(|s| s.starts_with("HTTP/1.") && s.contains("200"))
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

fn parse_data_dir_from_toml(path: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let cleaned = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = cleaned.strip_prefix("data_dir") {
            let rhs = rest.trim_start().strip_prefix('=')?.trim();
            let unquoted = rhs.trim_matches(|c| c == '"' || c == '\'');
            if !unquoted.is_empty() {
                return Some(PathBuf::from(unquoted));
            }
        }
    }
    None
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
        candidates.push(PathBuf::from(dir).join("daemon.token"));
    }
    for cfg in ["sovereign.toml", "../sovereign.toml"] {
        if let Some(dir) = parse_data_dir_from_toml(Path::new(cfg)) {
            candidates.push(dir.join("daemon.token"));
        }
    }
    candidates.push(PathBuf::from("data/daemon.token"));
    candidates.push(PathBuf::from("../data/daemon.token"));
    candidates.push(PathBuf::from("daemon.token"));
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local_app)
                .join("maos-sovereign")
                .join("daemon.token"),
        );
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/maos-sovereign/daemon.token"));
    }

    candidates
        .into_iter()
        .find_map(|p| read_token_from_file(&p))
}

fn spawn_daemon_if_needed(addr: &str) -> Option<Child> {
    if daemon_is_healthy(addr) {
        return None;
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
    for rel in [
        "target/release/sovereign.exe",
        "target/debug/sovereign.exe",
        "../target/release/sovereign.exe",
        "../target/debug/sovereign.exe",
        "target/release/sovereign",
        "target/debug/sovereign",
        "../target/release/sovereign",
        "../target/debug/sovereign",
    ] {
        let p = PathBuf::from(rel);
        if p.exists() {
            bins.push(p);
        }
    }
    bins.push(PathBuf::from("sovereign"));

    for bin in bins {
        if let Ok(child) = Command::new(&bin).args(["daemon"]).spawn() {
            for _ in 0..35 {
                if daemon_is_healthy(addr) && find_daemon_token().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
            return Some(child);
        }
    }
    None
}

fn resolve_target_url(addr: &str) -> WebviewUrl {
    if daemon_is_healthy(addr) {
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
            let spawned = spawn_daemon_if_needed(&addr_for_setup);
            if let Ok(mut guard) = child_for_setup.lock() {
                *guard = spawned;
            }
            let target = resolve_target_url(&addr_for_setup);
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

    #[test]
    fn resolves_fallback_app_when_daemon_offline() {
        let url = resolve_target_url("127.0.0.1:1");
        assert!(matches!(url, WebviewUrl::App(_)));
    }

    #[test]
    fn parses_data_dir_line_with_comments() {
        let tmp = std::env::temp_dir().join("maos_desktop_test_cfg.toml");
        fs::write(&tmp, "data_dir = \"C:/custom/data\" # comment\n").unwrap();
        let parsed = parse_data_dir_from_toml(&tmp);
        let _ = fs::remove_file(&tmp);
        assert_eq!(parsed, Some(PathBuf::from("C:/custom/data")));
    }
}
