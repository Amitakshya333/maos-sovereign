use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

#[cfg(target_os = "linux")]
use sovereign_types::NetStatus;
use sovereign_types::SocketObservation;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::io::ErrorKind;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use tracing::warn;

#[cfg(target_os = "linux")]
use crate::aggregate_status;
use crate::{classify_remote, LanMailTarget, RemoteKind};

#[cfg(target_os = "linux")]
pub(crate) fn snapshot_process_tree(root_pid: u32, allowed: &[LanMailTarget]) -> NetStatus {
    match snapshot_proc(root_pid, allowed) {
        Ok((lan_obs, viol_obs)) => aggregate_status(lan_obs, viol_obs),
        Err(err) => {
            warn!(error = %err, root_pid, "linux netmon failed");
            NetStatus::MonitorError(err)
        }
    }
}

#[cfg(target_os = "linux")]
fn snapshot_proc(
    root_pid: u32,
    allowed: &[LanMailTarget],
) -> Result<(Vec<SocketObservation>, Vec<SocketObservation>), String> {
    let pairs = collect_proc_pid_ppid(Path::new("/proc"))?;
    let allowed_pids = build_process_tree(root_pid, &pairs);
    let inode_to_pid = collect_socket_inodes(Path::new("/proc"), &allowed_pids)?;

    let mut lan_obs = Vec::new();
    let mut viol_obs = Vec::new();
    let tables = [
        ("tcp4", "/proc/net/tcp", false),
        ("tcp6", "/proc/net/tcp6", true),
        ("udp4", "/proc/net/udp", false),
        ("udp6", "/proc/net/udp6", true),
    ];

    for (proto, path, is_v6) in tables {
        let content = fs::read_to_string(path).map_err(|e| format!("read {path} failed: {e}"))?;
        parse_proc_net_table(
            proto,
            &content,
            is_v6,
            &inode_to_pid,
            allowed,
            &mut lan_obs,
            &mut viol_obs,
        )?;
    }

    Ok((lan_obs, viol_obs))
}

#[cfg(target_os = "linux")]
fn collect_proc_pid_ppid(proc_root: &Path) -> Result<Vec<(u32, u32)>, String> {
    let entries = fs::read_dir(proc_root)
        .map_err(|e| format!("read_dir {} failed: {e}", proc_root.display()))?;
    let mut pairs = Vec::new();
    for entry_res in entries {
        let entry = entry_res.map_err(|e| format!("proc dir entry error: {e}"))?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name_str.parse::<u32>() else {
            continue;
        };
        let stat_path = entry.path().join("stat");
        let content = match fs::read_to_string(&stat_path) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("read {} failed: {e}", stat_path.display())),
        };
        let (parsed_pid, ppid) = parse_proc_stat_ppid(&content)?;
        if parsed_pid != pid {
            return Err(format!(
                "pid mismatch in {}: expected {pid}, got {parsed_pid}",
                stat_path.display()
            ));
        }
        pairs.push((pid, ppid));
    }
    Ok(pairs)
}

#[cfg(target_os = "linux")]
fn collect_socket_inodes(
    proc_root: &Path,
    allowed_pids: &HashSet<u32>,
) -> Result<HashMap<u64, u32>, String> {
    let mut inodes = HashMap::new();
    for &pid in allowed_pids {
        let fd_dir = proc_root.join(pid.to_string()).join("fd");
        let entries = match fs::read_dir(&fd_dir) {
            Ok(it) => it,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("read_dir {} failed: {e}", fd_dir.display())),
        };
        for entry_res in entries {
            let entry = match entry_res {
                Ok(e) => e,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("fd entry error in {}: {e}", fd_dir.display())),
            };
            let target = match fs::read_link(entry.path()) {
                Ok(t) => t,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("read_link {} failed: {e}", entry.path().display())),
            };
            if let Some(s) = target.to_str() {
                if let Some(inode) = parse_socket_inode_link(s) {
                    inodes.insert(inode, pid);
                }
            }
        }
    }
    Ok(inodes)
}

pub(crate) fn build_process_tree(root_pid: u32, pairs: &[(u32, u32)]) -> HashSet<u32> {
    let mut tree = HashSet::new();
    tree.insert(root_pid);
    loop {
        let before = tree.len();
        for &(pid, ppid) in pairs {
            if pid != 0 && tree.contains(&ppid) {
                tree.insert(pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    tree
}

pub(crate) fn parse_proc_stat_ppid(stat: &str) -> Result<(u32, u32), String> {
    let l_paren = stat
        .find('(')
        .ok_or_else(|| "malformed /proc/<pid>/stat: missing '('".to_string())?;
    let r_paren = stat
        .rfind(')')
        .ok_or_else(|| "malformed /proc/<pid>/stat: missing ')'".to_string())?;
    if r_paren <= l_paren {
        return Err("malformed /proc/<pid>/stat: invalid comm delimiters".into());
    }

    let pid = stat[..l_paren]
        .trim()
        .parse::<u32>()
        .map_err(|e| format!("malformed /proc/<pid>/stat pid: {e}"))?;
    let rest = stat[r_paren + 1..].split_whitespace().collect::<Vec<_>>();
    if rest.len() < 2 {
        return Err("malformed /proc/<pid>/stat: missing state/ppid fields".into());
    }
    let ppid = rest[1]
        .parse::<u32>()
        .map_err(|e| format!("malformed /proc/<pid>/stat ppid: {e}"))?;
    Ok((pid, ppid))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_socket_inode_link(target: &str) -> Option<u64> {
    let inner = target.strip_prefix("socket:[")?.strip_suffix(']')?;
    inner.parse::<u64>().ok()
}

pub(crate) fn parse_proc_net_table(
    protocol: &str,
    content: &str,
    is_v6: bool,
    inode_to_pid: &HashMap<u64, u32>,
    allowed: &[LanMailTarget],
    lan_obs: &mut Vec<SocketObservation>,
    viol_obs: &mut Vec<SocketObservation>,
) -> Result<(), String> {
    let mut lines = content.lines();
    let header = lines
        .next()
        .ok_or_else(|| format!("empty /proc/net/{protocol} table"))?;
    if !header.contains("local_address")
        || (!header.contains("rem_address") && !header.contains("remote_address"))
    {
        return Err(format!(
            "unexpected header in /proc/net/{protocol}: {header}"
        ));
    }

    for (idx, line) in lines.enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 10 {
            return Err(format!(
                "malformed row {} in /proc/net/{protocol}: expected >=10 cols, got {}",
                idx + 2,
                cols.len()
            ));
        }

        let local = parse_hex_socket_addr(cols[1], is_v6)?;
        let remote = parse_hex_socket_addr(cols[2], is_v6)?;
        let inode = cols[9]
            .parse::<u64>()
            .map_err(|e| format!("invalid inode in /proc/net/{protocol}: {e}"))?;

        if inode == 0 {
            continue;
        }
        if let Some(&pid) = inode_to_pid.get(&inode) {
            let obs = SocketObservation {
                pid,
                protocol: protocol.to_string(),
                local_addr: local.to_string(),
                remote_addr: remote.to_string(),
            };
            match classify_remote(remote.ip(), remote.port(), allowed) {
                RemoteKind::LanScoped => lan_obs.push(obs),
                RemoteKind::External => viol_obs.push(obs),
                RemoteKind::Loopback => {}
            }
        }
    }

    Ok(())
}

fn parse_hex_socket_addr(token: &str, is_v6: bool) -> Result<SocketAddr, String> {
    let (ip_hex, port_hex) = token
        .split_once(':')
        .ok_or_else(|| format!("malformed socket token '{token}'"))?;
    let port = u16::from_str_radix(port_hex, 16)
        .map_err(|e| format!("invalid hex port '{port_hex}': {e}"))?;

    let ip = if is_v6 {
        if ip_hex.len() != 32 {
            return Err(format!(
                "invalid IPv6 hex length {} in '{ip_hex}'",
                ip_hex.len()
            ));
        }
        let mut bytes = [0u8; 16];
        for i in 0..4 {
            let word_hex = &ip_hex[i * 8..(i + 1) * 8];
            let word = u32::from_str_radix(word_hex, 16)
                .map_err(|e| format!("invalid IPv6 hex word '{word_hex}': {e}"))?;
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes());
        }
        IpAddr::V6(Ipv6Addr::from(bytes))
    } else {
        if ip_hex.len() != 8 {
            return Err(format!(
                "invalid IPv4 hex length {} in '{ip_hex}'",
                ip_hex.len()
            ));
        }
        let word = u32::from_str_radix(ip_hex, 16)
            .map_err(|e| format!("invalid IPv4 hex '{ip_hex}': {e}"))?;
        IpAddr::V4(Ipv4Addr::from(word.to_ne_bytes()))
    };

    Ok(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_with_spaces_and_parens_in_comm() {
        let line = "4210 (worker (gpu) #1) S 1001 4210 1001 0 -1 4194304 123 0";
        let (pid, ppid) = parse_proc_stat_ppid(line).expect("parse stat");
        assert_eq!(pid, 4210);
        assert_eq!(ppid, 1001);

        assert!(parse_proc_stat_ppid("4210 broken").is_err());
    }

    #[test]
    fn builds_process_tree_and_parses_inode_links() {
        let pairs = vec![(100, 1), (200, 100), (300, 200), (400, 999)];
        let tree = build_process_tree(100, &pairs);
        assert!(tree.contains(&100));
        assert!(tree.contains(&200));
        assert!(tree.contains(&300));
        assert!(!tree.contains(&400));

        assert_eq!(parse_socket_inode_link("socket:[987654]"), Some(987654));
        assert_eq!(parse_socket_inode_link("pipe:[123]"), None);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn parses_proc_net_tables_and_flags_external_peers() {
        let mut inodes = HashMap::new();
        inodes.insert(55501, 200);
        inodes.insert(55502, 200);

        // 0100007F:0050 -> 127.0.0.1:80 (loopback, ignored)
        // 010200C0:0050 -> 192.0.2.1:80 (external, flagged)
        let tcp_table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 0100007F:0050 01 00000000:00000000 00:00000000 00000000  1000        0 55501 1\n\
   1: 0A000002:A123 010200C0:0050 02 00000000:00000000 00:00000000 00000000  1000        0 55502 1\n";

        let mut obs = Vec::new();
        let mut lan_obs = Vec::new();
        parse_proc_net_table(
            "tcp4",
            tcp_table,
            false,
            &inodes,
            &[],
            &mut lan_obs,
            &mut obs,
        )
        .expect("parse tcp4");
        assert!(lan_obs.is_empty());
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].pid, 200);
        assert_eq!(obs[0].protocol, "tcp4");
        assert_eq!(obs[0].remote_addr, "192.0.2.1:80");

        // IPv6 loopback ::1 and external 2001:db8::1 (00000000 -> 2001:0db8 -> 0xB80D0120 in LE)
        // Note: Linux /proc/net/tcp6 and /proc/net/udp6 use `remote_address` (vs `rem_address` in v4).
        let mut inodes6 = HashMap::new();
        inodes6.insert(77701, 300);
        let tcp6_table = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000001000000:1F90 B80D0120000000000000000001000000:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 77701 1\n";
        let mut obs6 = Vec::new();
        let mut lan_obs6 = Vec::new();
        parse_proc_net_table(
            "tcp6",
            tcp6_table,
            true,
            &inodes6,
            &[],
            &mut lan_obs6,
            &mut obs6,
        )
        .expect("parse tcp6");
        assert!(lan_obs6.is_empty());
        assert_eq!(obs6.len(), 1);
        assert_eq!(obs6[0].remote_addr, "[2001:db8::1]:443");

        assert!(parse_proc_net_table(
            "tcp4",
            "bad header\n",
            false,
            &inodes,
            &[],
            &mut lan_obs,
            &mut obs
        )
        .is_err());
        assert!(parse_proc_net_table(
            "tcp4",
            "sl local_address rem_address\n0: bad\n",
            false,
            &inodes,
            &[],
            &mut lan_obs,
            &mut obs
        )
        .is_err());
    }
}
